use std::collections::{HashMap, HashSet};

use sunbird_sdk::{USER_SETTINGS, UserSettings};

use crate::core::{
   Author,
   CHUNK_TARGET_CHARS,
   ChatAttachment,
   ChatEmbed,
   ChatMessage,
   ChatPoll,
   ChatReaction,
   CollectMode,
   DEFAULT_GEMINI_MODEL,
   LogContext,
   MAX_SINGLE_PASS_CHARS,
   PAGE_SIZE,
   PeopleTags,
   UNREAD_SAFETY_CAP,
   WebhookMentionStyle,
   build_all_tabs_merge_prompt,
   build_all_tabs_prompt,
   build_chunk_notes_prompt,
   format_webhook_description,
   is_conversation,
   is_discord_webhook_url,
   iso_to_millis,
   json_escape,
   latest_messages,
   select_messages,
   split_log_into_chunks,
};
use crate::sunbird::plugin::{
   discord,
   host,
   http::{self, FetchError, Method, Request},
   json::Value as JsonValue,
   settings::{self, Value as SettingValue},
   storage,
   stores::{self, Cell},
};

const HOUR_MS: u64 = 3_600_000;
const BASE_PAGE_DELAY_MS: u32 = 1_000;
const JITTER_PAGE_DELAY_MS: u32 = 250;
const CHUNK_DELAY_MS: u32 = 500;
const CHECKPOINTS_STORAGE_KEY: &str = "channelCheckpoints";

#[derive(Clone, Debug)]
pub struct PluginSettings {
   pub api_key:          String,
   pub api_model:        String,
   pub language:         String,
   pub webhook_url:      String,
   pub webhook_mentions: WebhookMentionStyle,
   pub custom_prompt:    String,
}

impl PluginSettings {
   pub fn load() -> Self {
      Self {
         api_key:          get_text("apiKey"),
         api_model:        get_text("apiModel"),
         language:         get_text_or("language", "auto"),
         webhook_url:      get_text("webhookUrl"),
         webhook_mentions: WebhookMentionStyle::parse(&get_text_or("webhookMentions", "mentions")),
         custom_prompt:    get_text("customPrompt"),
      }
   }

   pub fn active_model(&self) -> String {
      let trimmed = self.api_model.trim();
      if trimmed.is_empty() {
         DEFAULT_GEMINI_MODEL.to_owned()
      } else {
         trimmed.to_owned()
      }
   }
}

fn get_text(key: &str) -> String {
   match settings::get(key) {
      SettingValue::Text(text) => text,
      _ => String::new(),
   }
}

fn get_text_or(key: &str, fallback: &str) -> String {
   match settings::get(key) {
      SettingValue::Text(text) if !text.is_empty() => text,
      _ => fallback.to_owned(),
   }
}

fn pad20(id: u64) -> String {
   format!("{id:020}")
}

fn cell_text(cell: &Cell) -> Option<String> {
   match cell {
      Cell::Text(s) => Some(s.clone()),
      Cell::Blob(bytes) => String::from_utf8(bytes.clone()).ok(),
      _ => None,
   }
}

#[derive(Clone, Copy, Debug)]
pub struct ChannelCheckpoint {
   pub last_msg_id:   u64,
   pub summarized_at: u64,
}

fn load_checkpoints() -> HashMap<u64, ChannelCheckpoint> {
   let mut map = HashMap::new();
   if let Some(raw) = storage::get(CHECKPOINTS_STORAGE_KEY)
      && let Some(val) = JsonValue::parse(&raw)
   {
      for (k, v) in val.entries() {
         if let (Ok(ch_id), Some(msg_id), Some(at)) = (
            k.parse::<u64>(),
            v.get("lastMsgId").and_then(|x| x.unsigned()),
            v.get("at").and_then(|x| x.unsigned()),
         ) {
            map.insert(
               ch_id,
               ChannelCheckpoint {
                  last_msg_id:   msg_id,
                  summarized_at: at,
               },
            );
         }
      }
   }
   map
}

pub fn get_channel_checkpoint(channel_id: u64) -> Option<ChannelCheckpoint> {
   load_checkpoints().get(&channel_id).copied()
}

pub fn save_channel_checkpoint(channel_id: u64, last_msg_id: u64, summarized_at: u64) {
   let mut map = load_checkpoints();
   map.insert(
      channel_id,
      ChannelCheckpoint {
         last_msg_id,
         summarized_at,
      },
   );
   // Keep at most 100 most recently summarized channels
   if map.len() > 100 {
      let mut entries: Vec<(u64, ChannelCheckpoint)> = map.into_iter().collect();
      entries.sort_by(|a, b| b.1.summarized_at.cmp(&a.1.summarized_at));
      entries.truncate(100);
      map = entries.into_iter().collect();
   }
   let mut json = String::from("{");
   for (i, (ch, cp)) in map.iter().enumerate() {
      if i > 0 {
         json.push(',');
      }
      json.push_str(&format!(
         "\"{ch}\":{{\"lastMsgId\":\"{}\",\"at\":{}}}",
         cp.last_msg_id, cp.summarized_at
      ));
   }
   json.push('}');
   let _ = storage::set(CHECKPOINTS_STORAGE_KEY, &json);
}

pub async fn get_discord_locale() -> String {
   if let Ok(rows) = stores::sql(USER_SETTINGS.to_owned(), Vec::new()).await
      && let Some(Cell::Blob(proto)) = rows.rows.first().and_then(|r| r.first())
      && let Some(locale) = UserSettings::new(proto).locale()
      && !locale.is_empty()
   {
      return locale.to_owned();
   }
   if let Ok(rows) = stores::sql(
      "SELECT CAST(v AS TEXT) FROM meta WHERE k = 'me' LIMIT 1".to_owned(),
      Vec::new(),
   )
   .await
      && let Some(raw) = rows.rows.first().and_then(|r| r.first()).and_then(cell_text)
      && let Some(val) = JsonValue::parse(&raw)
      && let Some(locale) = val.get("locale").and_then(|v| v.text())
      && !locale.is_empty()
   {
      return locale;
   }
   "en-US".to_owned()
}

#[derive(Clone, Debug, Default)]
pub struct UnreadState {
   pub ack_message_id: Option<u64>,
   pub mention_count:  u64,
   pub has_unread:     bool,
}

pub async fn read_channel_unread_state(channel_id: u64) -> UnreadState {
   let padded = pad20(channel_id);
   let mut ack_message_id = None;
   let mut last_message_id = None;
   let mut mention_count = 0u64;

   if let Ok(rows) = stores::sql(
      "SELECT CAST(v AS TEXT) FROM read_states WHERE k = ? LIMIT 1".to_owned(),
      vec![padded.clone()],
   )
   .await
      && let Some(raw) = rows.rows.first().and_then(|r| r.first()).and_then(cell_text)
      && let Some(val) = JsonValue::parse(&raw)
   {
      ack_message_id = val.get("ack_message_id").and_then(|v| v.unsigned());
      last_message_id = val.get("last_message_id").and_then(|v| v.unsigned());
      mention_count = val.get("mention_count").and_then(|v| v.unsigned()).unwrap_or(0);
   }

   if last_message_id.is_none()
      && let Ok(rows) = stores::sql(
         "SELECT CAST(v AS TEXT) FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
         vec![format!("%:{padded}")],
      )
      .await
      && let Some(raw) = rows.rows.first().and_then(|r| r.first()).and_then(cell_text)
      && let Some(val) = JsonValue::parse(&raw)
   {
      last_message_id = val.get("last_message_id").and_then(|v| v.unsigned());
   }

   let has_unread = match (ack_message_id, last_message_id) {
      (Some(ack), Some(last)) => last > ack || mention_count > 0,
      _ => mention_count > 0,
   };

   UnreadState {
      ack_message_id,
      mention_count,
      has_unread,
   }
}

#[derive(Clone, Debug, Default)]
pub struct ChannelMeta {
   pub guild_id:      Option<u64>,
   pub channel_name:  String,
   pub guild_name:    String,
   pub nick_by_id:    HashMap<u64, String>,
   pub user_by_id:    HashMap<u64, Author>,
   pub role_by_id:    HashMap<u64, String>,
   pub channel_by_id: HashMap<u64, String>,
}

impl ChannelMeta {
   pub fn display_name(&self, author: Option<&Author>) -> String {
      let Some(a) = author else {
         return "Unknown".to_owned();
      };
      if let Some(nick) = self.nick_by_id.get(&a.id)
         && !nick.is_empty()
      {
         return nick.clone();
      }
      if let Some(global) = a.global_name.as_deref().filter(|s| !s.is_empty()) {
         return global.to_owned();
      }
      if !a.username.is_empty() {
         return a.username.clone();
      }
      if let Some(cached) = self.user_by_id.get(&a.id) {
         return cached
            .global_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&cached.username)
            .to_owned();
      }
      a.id.to_string()
   }

   pub fn display_name_by_id(&self, id: u64) -> String {
      if let Some(nick) = self.nick_by_id.get(&id)
         && !nick.is_empty()
      {
         return nick.clone();
      }
      if let Some(user) = self.user_by_id.get(&id) {
         if let Some(global) = user.global_name.as_deref().filter(|s| !s.is_empty()) {
            return global.to_owned();
         }
         if !user.username.is_empty() {
            return user.username.clone();
         }
      }
      id.to_string()
   }
}

pub struct TaggedLogContext<'a> {
   pub meta:        &'a ChannelMeta,
   pub people_tags: PeopleTags,
   pub reply_cache: HashMap<u64, Author>,
}

impl<'a> TaggedLogContext<'a> {
   pub fn new(meta: &'a ChannelMeta) -> Self {
      Self {
         meta,
         people_tags: PeopleTags::default(),
         reply_cache: HashMap::new(),
      }
   }
}

impl LogContext for TaggedLogContext<'_> {
   fn name_of(&mut self, author: Option<&Author>) -> String {
      let Some(a) = author else {
         return "Unknown".to_owned();
      };
      let name = self.meta.display_name(Some(a));
      self.people_tags.label(a.id, &name)
   }

   fn user_name(&mut self, id: u64) -> Option<String> {
      let name = self.meta.display_name_by_id(id);
      if name == id.to_string() && !self.meta.user_by_id.contains_key(&id) {
         return None;
      }
      Some(self.people_tags.label(id, &name))
   }

   fn role_name(&self, id: u64) -> Option<String> {
      self.meta.role_by_id.get(&id).cloned()
   }

   fn channel_name(&self, id: u64) -> Option<String> {
      self.meta.channel_by_id.get(&id).cloned()
   }

   fn reply_author(&mut self, message_id: u64) -> Option<String> {
      let author = self.reply_cache.get(&message_id)?.clone();
      Some(self.name_of(Some(&author)))
   }
}

fn collect_mentioned_user_ids(messages: &[ChatMessage]) -> HashSet<u64> {
   let mut ids = HashSet::new();
   for msg in messages {
      let bytes = msg.content.as_bytes();
      let mut i = 0;
      while i < bytes.len() {
         if bytes[i] == b'<'
            && let Some(rel) = bytes[i + 1..].iter().position(|&b| b == b'>')
         {
            let inner = &msg.content[i + 1..i + 1 + rel];
            if let Some(rest) = inner.strip_prefix("@!").or_else(|| inner.strip_prefix('@'))
               && let Ok(id) = rest.parse::<u64>()
            {
               ids.insert(id);
            }
            i += rel + 2;
            continue;
         }
         i += 1;
      }
   }
   ids
}

pub async fn load_channel_metadata(channel_id: u64, messages: &[ChatMessage]) -> ChannelMeta {
   let mut meta = ChannelMeta {
      channel_name: format!("channel-{channel_id}"),
      guild_name:   "Direct Message".to_owned(),
      ..Default::default()
   };

   for msg in messages {
      if let Some(a) = &msg.author {
         meta.user_by_id.insert(a.id, a.clone());
      }
      if let Some(a) = &msg.referenced_author {
         meta.user_by_id.insert(a.id, a.clone());
      }
   }

   let padded_ch = pad20(channel_id);
   let mut dm_recipient_ids: Vec<u64> = Vec::new();

   if let Ok(rows) = stores::sql(
      "SELECT CAST(v AS TEXT) FROM channels WHERE k LIKE ? LIMIT 1".to_owned(),
      vec![format!("%:{padded_ch}")],
   )
   .await
      && let Some(raw) = rows.rows.first().and_then(|r| r.first()).and_then(cell_text)
      && let Some(ch) = JsonValue::parse(&raw)
   {
      if let Some(gid) = ch.get("guild_id").and_then(|v| v.unsigned())
         && gid > 0
      {
         meta.guild_id = Some(gid);
      }
      if let Some(name) = ch.get("name").and_then(|v| v.text())
         && !name.is_empty()
      {
         meta.channel_name = name;
      }
      if let Some(recips) = ch.get("recipient_ids") {
         for item in recips.items() {
            if let Some(uid) = item.unsigned() {
               dm_recipient_ids.push(uid);
            }
         }
      }
   }

   if let Some(gid) = meta.guild_id {
      let gpad = pad20(gid);
      if let Ok(rows) = stores::sql(
         "SELECT CAST(v AS TEXT) FROM guilds WHERE k = ? LIMIT 1".to_owned(),
         vec![gpad.clone()],
      )
      .await
         && let Some(raw) = rows.rows.first().and_then(|r| r.first()).and_then(cell_text)
         && let Some(g) = JsonValue::parse(&raw)
      {
         if let Some(name) = g
            .get("properties")
            .and_then(|p| p.get("name"))
            .and_then(|v| v.text())
            .or_else(|| g.get("name").and_then(|v| v.text()))
         {
            meta.guild_name = name;
         }
         if let Some(roles) = g.get("roles") {
            for role in roles.items() {
               if let (Some(id), Some(name)) = (
                  role.get("id").and_then(|v| v.unsigned()),
                  role.get("name").and_then(|v| v.text()),
               ) {
                  meta.role_by_id.insert(id, name);
               }
            }
         }
      }

      if !messages.is_empty() {
         let range_start = format!("{gpad}:");
         let range_end = format!("{gpad};");
         if let Ok(rows) = stores::sql(
            "SELECT CAST(v AS TEXT) FROM channels WHERE k >= ? AND k < ? LIMIT 1000".to_owned(),
            vec![range_start.clone(), range_end.clone()],
         )
         .await
         {
            for row in &rows.rows {
               if let Some(raw) = row.first().and_then(cell_text)
                  && let Some(ch) = JsonValue::parse(&raw)
                  && let (Some(id), Some(name)) = (
                     ch.get("id").and_then(|v| v.unsigned()),
                     ch.get("name").and_then(|v| v.text()),
                  )
               {
                  meta.channel_by_id.insert(id, name);
               }
            }
         }

         if let Ok(rows) = stores::sql(
            "SELECT CAST(v AS TEXT) FROM members WHERE k >= ? AND k < ? LIMIT 4000".to_owned(),
            vec![range_start, range_end],
         )
         .await
         {
            for row in &rows.rows {
               if let Some(raw) = row.first().and_then(cell_text)
                  && let Some(m) = JsonValue::parse(&raw)
                  && let Some(uid) = m
                     .get("user_id")
                     .and_then(|v| v.unsigned())
                     .or_else(|| m.get("user").and_then(|u| u.get("id")).and_then(|v| v.unsigned()))
                  && let Some(nick) = m.get("nick").and_then(|v| v.text())
                  && !nick.is_empty()
               {
                  meta.nick_by_id.insert(uid, nick);
               }
            }
         }
      }
   }

   let mut missing_users: Vec<u64> = Vec::new();
   let mut seen = HashSet::new();
   for uid in collect_mentioned_user_ids(messages)
      .into_iter()
      .chain(dm_recipient_ids.iter().copied())
   {
      if !meta.user_by_id.contains_key(&uid) && seen.insert(uid) {
         missing_users.push(uid);
      }
   }

   for chunk in missing_users.chunks(80) {
      let placeholders = vec!["?"; chunk.len()].join(",");
      let query = format!("SELECT CAST(v AS TEXT) FROM users WHERE k IN ({placeholders})");
      let args: Vec<String> = chunk.iter().map(|id| pad20(*id)).collect();
      if let Ok(rows) = stores::sql(query, args).await {
         for row in &rows.rows {
            if let Some(raw) = row.first().and_then(cell_text)
               && let Some(u) = JsonValue::parse(&raw)
               && let Some(id) = u.get("id").and_then(|v| v.unsigned())
            {
               let username = u.get("username").and_then(|v| v.text()).unwrap_or_default();
               let global_name = u.get("global_name").and_then(|v| v.text());
               let bot = u.get("bot").and_then(|v| v.boolean()).unwrap_or(false);
               meta.user_by_id.insert(
                  id,
                  Author {
                     id,
                     username,
                     global_name,
                     bot,
                  },
               );
            }
         }
      }
   }

   if meta.guild_id.is_none()
      && meta.channel_name.starts_with("channel-")
      && !dm_recipient_ids.is_empty()
   {
      let names: Vec<String> = dm_recipient_ids
         .iter()
         .map(|uid| meta.display_name_by_id(*uid))
         .collect();
      meta.channel_name = names.join(", ");
   }

   meta
}

pub fn parse_chat_message(val: &JsonValue) -> Option<ChatMessage> {
   let id = val.get("id").and_then(|v| v.unsigned())?;
   let kind = val.get("type").and_then(|v| v.unsigned()).unwrap_or(0) as u8;
   let timestamp_ms = val
      .get("timestamp")
      .and_then(|v| v.text())
      .map(|ts| iso_to_millis(&ts))
      .unwrap_or(0);
   let content = val.get("content").and_then(|v| v.text()).unwrap_or_default();

   let parse_author = |obj: &JsonValue| -> Option<Author> {
      let uid = obj.get("id").and_then(|v| v.unsigned())?;
      Some(Author {
         id:          uid,
         username:    obj.get("username").and_then(|v| v.text()).unwrap_or_default(),
         global_name: obj.get("global_name").and_then(|v| v.text()),
         bot:         obj.get("bot").and_then(|v| v.boolean()).unwrap_or(false),
      })
   };

   let author = val.get("author").and_then(|a| parse_author(&a));

   let attachments = val
      .get("attachments")
      .map(|list| {
         list
            .items()
            .into_iter()
            .map(|a| ChatAttachment {
               filename:    a.get("filename").and_then(|v| v.text()).unwrap_or_default(),
               description: a.get("description").and_then(|v| v.text()),
            })
            .collect()
      })
      .unwrap_or_default();

   let embeds = val
      .get("embeds")
      .map(|list| {
         list
            .items()
            .into_iter()
            .map(|e| ChatEmbed {
               title:       e.get("title").and_then(|v| v.text()),
               description: e.get("description").and_then(|v| v.text()),
            })
            .collect()
      })
      .unwrap_or_default();

   let stickers = val
      .get("sticker_items")
      .map(|list| {
         list
            .items()
            .into_iter()
            .filter_map(|s| s.get("name").and_then(|v| v.text()))
            .collect()
      })
      .unwrap_or_default();

   let reactions = val
      .get("reactions")
      .map(|list| {
         list
            .items()
            .into_iter()
            .filter_map(|r| {
               let name = r.get("emoji").and_then(|e| e.get("name")).and_then(|v| v.text())?;
               let count = r.get("count").and_then(|v| v.unsigned()).unwrap_or(0) as u32;
               Some(ChatReaction { name, count })
            })
            .collect()
      })
      .unwrap_or_default();

   let poll = val.get("poll").and_then(|p| {
      let question = p
         .get("question")
         .and_then(|q| q.get("text"))
         .and_then(|v| v.text())
         .unwrap_or_default();
      let mut counts: HashMap<u64, u32> = HashMap::new();
      if let Some(res) = p.get("results").and_then(|r| r.get("answer_counts")) {
         for item in res.items() {
            if let (Some(aid), Some(cnt)) = (
               item.get("id").and_then(|v| v.unsigned()),
               item.get("count").and_then(|v| v.unsigned()),
            ) {
               counts.insert(aid, cnt as u32);
            }
         }
      }
      let answers = p
         .get("answers")
         .map(|list| {
            list
               .items()
               .into_iter()
               .filter_map(|a| {
                  let aid = a.get("answer_id").and_then(|v| v.unsigned()).unwrap_or(0);
                  let label = a
                     .get("poll_media")
                     .and_then(|m| m.get("text"))
                     .and_then(|v| v.text())?;
                  Some((label, counts.get(&aid).copied()))
               })
               .collect::<Vec<_>>()
         })
         .unwrap_or_default();
      if question.is_empty() && answers.is_empty() {
         None
      } else {
         Some(ChatPoll { question, answers })
      }
   });

   let forwarded_contents = val
      .get("message_snapshots")
      .map(|list| {
         list
            .items()
            .into_iter()
            .filter_map(|snap| {
               snap
                  .get("message")
                  .and_then(|m| m.get("content"))
                  .and_then(|v| v.text())
            })
            .filter(|s| !s.trim().is_empty())
            .collect()
      })
      .unwrap_or_default();

   let reply_to_id = val
      .get("message_reference")
      .and_then(|r| r.get("message_id"))
      .and_then(|v| v.unsigned());

   let referenced_author = val
      .get("referenced_message")
      .and_then(|m| m.get("author"))
      .and_then(|a| parse_author(&a));

   Some(ChatMessage {
      id,
      kind,
      timestamp_ms,
      content,
      author,
      attachments,
      embeds,
      stickers,
      reactions,
      poll,
      forwarded_contents,
      reply_to_id,
      referenced_author,
   })
}

#[derive(Clone, Debug)]
pub struct CollectParams {
   pub channel_id:         u64,
   pub mode:               CollectMode,
   pub limit:              usize,
   pub hours:              u64,
   pub stop_at_message_id: Option<u64>,
   pub include_stop:       bool,
}

pub struct CollectOutcome {
   pub messages:  Vec<ChatMessage>,
   pub cancelled: bool,
}

fn next_jitter(state: &mut u64) -> u32 {
   *state = state
      .wrapping_mul(6_364_136_223_846_793_005)
      .wrapping_add(1_442_695_040_888_963_407);
   ((*state >> 33) as u32) % (JITTER_PAGE_DELAY_MS + 1)
}

pub async fn collect_channel_messages<F, C>(
   params: &CollectParams,
   is_cancelled: C,
   mut on_progress: F,
) -> Result<CollectOutcome, String>
where
   C: Fn() -> bool,
   F: FnMut(usize, Option<usize>, Option<&str>),
{
   let now = host::now();
   let cutoff = if params.mode == CollectMode::Time {
      Some(now.saturating_sub(params.hours * HOUR_MS))
   } else {
      None
   };
   let target_limit = match params.mode {
      CollectMode::Count => params.limit.clamp(1, UNREAD_SAFETY_CAP),
      CollectMode::Time | CollectMode::Unread | CollectMode::SinceLast => UNREAD_SAFETY_CAP,
   };
   let hint_total = match params.mode {
      CollectMode::Count => Some(target_limit),
      _ => None,
   };

   let mut collected: Vec<ChatMessage> = Vec::new();
   let mut before: Option<u64> = None;
   let mut rng_state = now ^ params.channel_id;
   let mut page = 0usize;

   loop {
      if is_cancelled() {
         collected.reverse();
         return Ok(CollectOutcome {
            messages:  collected,
            cancelled: true,
         });
      }

      if page > 0 {
         let delay = BASE_PAGE_DELAY_MS + next_jitter(&mut rng_state);
         host::sleep(delay).await;
         if is_cancelled() {
            collected.reverse();
            return Ok(CollectOutcome {
               messages:  collected,
               cancelled: true,
            });
         }
      }
      page += 1;

      let path = match before {
         Some(id) => format!("/channels/{}/messages?limit={PAGE_SIZE}&before={id}", params.channel_id),
         None => format!("/channels/{}/messages?limit={PAGE_SIZE}", params.channel_id),
      };

      let mut retried = false;
      let resp = loop {
         match discord::get(path.clone()).await {
            Ok(r) if r.status == 429 => {
               let wait_sec = JsonValue::parse(&r.body)
                  .and_then(|v| v.get("retry_after"))
                  .and_then(|v| v.number())
                  .unwrap_or(2.0)
                  .clamp(0.5, 15.0);
               let wait_ms = (wait_sec * 1000.0) as u32 + 250;
               let note = format!("Rate limited · waiting {:.1}s", wait_ms as f32 / 1000.0);
               on_progress(collected.len(), hint_total, Some(&note));
               host::sleep(wait_ms).await;
               if is_cancelled() {
                  collected.reverse();
                  return Ok(CollectOutcome {
                     messages:  collected,
                     cancelled: true,
                  });
               }
            },
            Ok(r) => break r,
            Err(err) => {
               if !retried {
                  retried = true;
                  host::sleep(1200).await;
                  continue;
               }
               return Err(format!("Discord request failed: {err:?}"));
            },
         }
      };

      if resp.status < 200 || resp.status >= 300 {
         return Err(format!("Discord API error (HTTP {})", resp.status));
      }

      let Some(parsed) = JsonValue::parse(&resp.body) else {
         return Err("Failed to parse Discord messages response.".to_owned());
      };
      let items = parsed.items();
      if items.is_empty() {
         break;
      }

      let mut batch: Vec<ChatMessage> = Vec::with_capacity(items.len());
      let mut oldest_id: Option<u64> = None;
      for item in &items {
         if let Some(msg) = parse_chat_message(item) {
            oldest_id = Some(msg.id);
            batch.push(msg);
         }
      }
      if batch.is_empty() {
         break;
      }

      let mut reached_boundary = false;
      for msg in batch {
         if let Some(stop_id) = params.stop_at_message_id {
            if msg.id < stop_id {
               reached_boundary = true;
               break;
            }
            if msg.id == stop_id && !params.include_stop {
               reached_boundary = true;
               break;
            }
         }
         if let Some(c) = cutoff
            && msg.timestamp_ms > 0
            && msg.timestamp_ms < c
         {
            reached_boundary = true;
            break;
         }
         if is_conversation(&msg) {
            collected.push(msg.clone());
         }
         if let Some(stop_id) = params.stop_at_message_id
            && msg.id == stop_id
            && params.include_stop
         {
            reached_boundary = true;
            break;
         }
         if collected.len() >= target_limit {
            reached_boundary = true;
            break;
         }
      }

      on_progress(collected.len(), hint_total, None);

      if reached_boundary || items.len() < PAGE_SIZE || oldest_id == before {
         break;
      }
      before = oldest_id;
   }

   collected.reverse();
   let final_messages = match params.mode {
      CollectMode::Count => latest_messages(collected, target_limit),
      CollectMode::Time => select_messages(&collected, cutoff.unwrap_or(0)),
      CollectMode::Unread | CollectMode::SinceLast => collected,
   };

   Ok(CollectOutcome {
      messages:  final_messages,
      cancelled: false,
   })
}

fn friendly_gemini_error(status: u16, body: &str) -> String {
   let detail = JsonValue::parse(body)
      .and_then(|v| v.get("error"))
      .and_then(|e| e.get("message"))
      .and_then(|m| m.text())
      .unwrap_or_default();
   match status {
      400 => format!("Gemini rejected the request (400): {detail}"),
      401 | 403 => "Invalid or unauthorized Gemini API key. Check Plugin Settings.".to_owned(),
      404 => format!(
         "Gemini model not found (404). Check the model name in settings.{}",
         if detail.is_empty() { String::new() } else { format!(" ({detail})") }
      ),
      429 => "Gemini rate limit or quota exceeded (429). Wait a moment and try again.".to_owned(),
      500..=599 => format!("Gemini server error (HTTP {status}). Please try again."),
      _ => format!("Gemini API error (HTTP {status}): {detail}"),
   }
}

pub async fn call_gemini(
   api_key: &str,
   model: &str,
   prompt: &str,
   max_output_tokens: u32,
) -> Result<String, String> {
   let key = api_key.trim();
   if key.is_empty() {
      return Err("Gemini API key is not set. Open Plugin Settings → Chat Summaries.".to_owned());
   }
   let model_name = if model.trim().is_empty() {
      DEFAULT_GEMINI_MODEL
   } else {
      model.trim()
   };
   let url = format!(
      "https://generativelanguage.googleapis.com/v1beta/models/{model_name}:generateContent"
   );
   let payload = format!(
      "{{\"contents\":[{{\"parts\":[{{\"text\":{}}}]}}],\"generationConfig\":{{\"temperature\":0.3,\"maxOutputTokens\":{max_output_tokens}}}}}",
      json_escape(prompt)
   );

   let retry_delays = [1500u32, 3500u32];
   let mut attempt = 0usize;

   loop {
      let req = Request {
         method:  Method::Post,
         url:     url.clone(),
         headers: vec![
            ("content-type".to_owned(), "application/json".to_owned()),
            ("x-goog-api-key".to_owned(), key.to_owned()),
         ],
         body:    Some(payload.as_bytes().to_vec()),
      };

      match http::fetch(req).await {
         Ok(resp) if (200..300).contains(&resp.status) => {
            let body_str = String::from_utf8_lossy(&resp.body);
            let Some(val) = JsonValue::parse(&body_str) else {
               return Err("Gemini returned malformed JSON.".to_owned());
            };
            let text = val
               .get("candidates")
               .and_then(|c| c.items().into_iter().next())
               .and_then(|first| first.get("content"))
               .and_then(|content| content.get("parts"))
               .map(|parts| {
                  parts
                     .items()
                     .into_iter()
                     .filter_map(|p| p.get("text").and_then(|t| t.text()))
                     .collect::<Vec<_>>()
                     .join("")
               })
               .unwrap_or_default();
            if text.trim().is_empty() {
               return Err("Gemini returned an empty summary.".to_owned());
            }
            return Ok(text.trim().to_owned());
         },
         Ok(resp) => {
            let body_str = String::from_utf8_lossy(&resp.body).into_owned();
            if (resp.status == 429 || resp.status >= 500) && attempt < retry_delays.len() {
               let delay = retry_delays[attempt];
               attempt += 1;
               host::sleep(delay).await;
               continue;
            }
            return Err(friendly_gemini_error(resp.status, &body_str));
         },
         Err(err) => {
            let retryable = matches!(err, FetchError::Timeout | FetchError::Network(_));
            if retryable && attempt < retry_delays.len() {
               let delay = retry_delays[attempt];
               attempt += 1;
               host::sleep(delay).await;
               continue;
            }
            return Err(match err {
               FetchError::Timeout => {
                  "Gemini request timed out. Try fewer messages or a faster model.".to_owned()
               },
               FetchError::BadUrl => "Invalid Gemini model name or URL.".to_owned(),
               FetchError::TooLarge => "Gemini response was too large.".to_owned(),
               FetchError::Network(msg) => format!("Network error contacting Gemini: {msg}"),
            });
         },
      }
   }
}

pub async fn generate_all_tabs_with_auto_chunking<C, F>(
   api_key: &str,
   model: &str,
   chat_log: &str,
   language: &str,
   custom_prompt: &str,
   is_cancelled: C,
   mut on_status: F,
) -> Result<String, String>
where
   C: Fn() -> bool,
   F: FnMut(f32, &str),
{
   const ALL_TABS_MAX_TOKENS: u32 = 2000;

   if chat_log.len() <= MAX_SINGLE_PASS_CHARS {
      on_status(0.70, "Summarizing…");
      let prompt = build_all_tabs_prompt(language, custom_prompt, chat_log);
      return call_gemini(api_key, model, &prompt, ALL_TABS_MAX_TOKENS).await;
   }

   let chunks = split_log_into_chunks(chat_log, CHUNK_TARGET_CHARS);
   let total = chunks.len();
   let mut notes = Vec::with_capacity(total);

   for (idx, chunk) in chunks.iter().enumerate() {
      if is_cancelled() {
         return Err("Cancelled.".to_owned());
      }
      if idx > 0 {
         host::sleep(CHUNK_DELAY_MS).await;
      }
      let frac = 0.50 + 0.38 * ((idx as f32) / (total as f32));
      on_status(frac, &format!("Summarizing part {}/{total}…", idx + 1));
      let chunk_prompt = build_chunk_notes_prompt(chunk, idx + 1, total, language);
      let note = call_gemini(api_key, model, &chunk_prompt, 700).await?;
      notes.push(note);
   }

   if is_cancelled() {
      return Err("Cancelled.".to_owned());
   }
   host::sleep(CHUNK_DELAY_MS).await;
   on_status(0.92, "Finalizing summary…");
   let merge_prompt = build_all_tabs_merge_prompt(language, custom_prompt, &notes);
   call_gemini(api_key, model, &merge_prompt, ALL_TABS_MAX_TOKENS).await
}

pub async fn test_gemini_connection() -> Result<String, String> {
   let cfg = PluginSettings::load();
   let model = cfg.active_model();
   let started = host::now();
   let _ = call_gemini(&cfg.api_key, &model, "Reply with the single word OK.", 16).await?;
   let elapsed = host::now().saturating_sub(started);
   Ok(format!("{model} · {elapsed}ms"))
}

pub async fn send_to_webhook<F: Fn(u64) -> String>(
   webhook_url: &str,
   author: Option<&str>,
   title: &str,
   summary: &str,
   footer: &str,
   mention_style: WebhookMentionStyle,
   name_of: F,
) -> Result<(), String> {
   let url = webhook_url.trim();
   if url.is_empty() {
      return Err("Discord Webhook URL is not set in Plugin Settings.".to_owned());
   }
   if !is_discord_webhook_url(url) {
      return Err("Webhook URL must be an official Discord webhook URL.".to_owned());
   }

   let description = format_webhook_description(summary, mention_style, name_of);
   let author_field = match author.map(str::trim).filter(|s| !s.is_empty()) {
      Some(name) => format!("\"author\":{{\"name\":{}}},", json_escape(name)),
      None => String::new(),
   };
   let footer_field = if !footer.trim().is_empty() {
      format!(",\"footer\":{{\"text\":{}}}", json_escape(footer))
   } else {
      String::new()
   };
   let body = format!(
      "{{\"embeds\":[{{{author_field}\"title\":{},\"description\":{},\"color\":5793266{footer_field}}}]}}",
      json_escape(title),
      json_escape(&description)
   );

   let req = Request {
      method:  Method::Post,
      url:     url.to_owned(),
      headers: vec![("content-type".to_owned(), "application/json".to_owned())],
      body:    Some(body.into_bytes()),
   };
   let resp = http::fetch(req)
      .await
      .map_err(|e| format!("Webhook request failed: {e:?}"))?;
   if !(200..300).contains(&resp.status) {
      return Err(format!("Webhook failed (HTTP {})", resp.status));
   }
   Ok(())
}
