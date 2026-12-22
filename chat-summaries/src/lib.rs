mod api;
mod core;
mod ui;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use exports::sunbird::plugin::ui_handler::Event as UiEvent;
use sunbird::plugin::{
   gateway::{self, Filter as GatewayFilter, Payload, Subscription},
   host,
   json::Value as JsonValue,
   log::{self, Level},
   settings::{self, Choice as SettingChoice, Kind as SettingKind, Select as SettingSelect, Spec as SettingSpec},
   storage,
   types::{Icon, Place},
   ui::{
      Action,
      Button,
      ButtonStyle,
      Choice as UiChoice,
      Component,
      MenuTarget,
      MessageAction,
      Mounted,
      Node,
      add_menu_action,
      copy,
      current_place,
      mount,
      notify,
      toast,
   },
};
use sunbird_sdk::{Event as GatewayEvent, Slot};

use crate::api::{
   ChannelMeta,
   CollectParams,
   PluginSettings,
   TaggedLogContext,
   collect_channel_messages,
   generate_all_tabs_with_auto_chunking,
   get_channel_checkpoint,
   get_discord_locale,
   load_channel_metadata,
   parse_chat_message,
   read_channel_unread_state,
   save_channel_checkpoint,
   send_to_webhook,
   test_gemini_connection,
};
use crate::core::{
   Author,
   AutoRule,
   AutoTriggerKind,
   ChatAttachment,
   ChatEmbed,
   ChatMessage,
   CollectMode,
   DEFAULT_GEMINI_MODEL,
   MAX_AUTO_RULES,
   MAX_BUFFER_PER_CHANNEL,
   MESSAGE_COUNTS,
   SummaryFormat,
   TIME_RANGES,
   build_chat_log,
   format_clock,
   is_conversation,
   is_discord_webhook_url,
   is_segment_header,
   json_escape,
   language_name,
   mentions_to_names,
   parse_all_tabs_response,
   parse_topic,
   split_by_span,
   split_into_segments,
   time_range_bounds,
};
use crate::ui::{
   AutoChannelEntry,
   AutoState,
   AutoView,
   DashboardState,
   DashboardView,
   HistoryView,
   ResultView,
   SummaryResult,
   TAG_AUTO_DEL_BASE,
   TAG_AUTO_ENABLE_TOGGLE,
   TAG_AUTO_FOOTER_BACK,
   TAG_AUTO_FOOTER_DONE,
   TAG_AUTO_RUN_NOW,
   TAG_AUTO_SELECT_BASE,
   TAG_AUTO_TRIGGER_SEG,
   TAG_AUTO_VALUE_SLIDER,
   TAG_AUTO_WEBHOOK_SEG,
   TAG_DASH_FOOTER_AUTO,
   TAG_DASH_FOOTER_CANCEL,
   TAG_DASH_FOOTER_HISTORY,
   TAG_DASH_FOOTER_RUN,
   TAG_DASH_MODE_BTN_BASE,
   TAG_DASH_MODE_SEG,
   TAG_DASH_VALUE_BTN_BASE,
   TAG_DASH_VALUE_SLIDER,
   TAG_HEADER_BTN,
   TAG_HIST_DEL_BASE,
   TAG_HIST_FOOTER_BACK,
   TAG_HIST_FOOTER_CLEAR,
   TAG_HIST_FOOTER_COPY,
   TAG_HIST_FOOTER_WEBHOOK,
   TAG_HIST_SELECT_BASE,
   TAG_HIST_VARIANT_TABS,
   TAG_MENU_AUTO,
   TAG_MENU_CHANNEL,
   TAG_RES_FOOTER_COPY,
   TAG_RES_FOOTER_HISTORY,
   TAG_RES_FOOTER_WEBHOOK,
   TAG_RES_TABS,
   open_auto_dialog,
   open_dashboard,
   open_history_dialog,
   open_result_dialog,
   refresh_auto_view,
   refresh_dashboard_scope,
   replace_result_body,
   select_history_item,
   set_dashboard_busy,
   update_auto_caption,
   update_dashboard_caption,
   update_dashboard_progress,
};

const PREFS_STORAGE_KEY: &str = "dashboardOptions";
const HISTORY_STORAGE_KEY: &str = "summaryHistory";
const AUTO_RULES_STORAGE_KEY: &str = "autoRules";
const HISTORY_LIMIT: usize = 20;
const TAG_GW_MESSAGE_CREATE: u32 = 900;
const TAG_DEFER_AUTO_TICK: u32 = 901;
const TAG_DEFER_AUTO_RUN: u32 = 902;
const AUTO_TICK_MS: u32 = 30_000;

struct HeaderButton {
   node:     Node,
   _mounted: Mounted,
}

#[derive(Default)]
struct Registrations {
   header_btn:   Option<HeaderButton>,
   channel_menu: Option<Action>,
   auto_menu:    Option<Action>,
   gw_messages:  Option<Subscription>,
}

enum ActiveDialog {
   None,
   Dashboard(DashboardView),
   Result {
      view:   ResultView,
      result: SummaryResult,
   },
   History {
      view:     HistoryView,
      selected: usize,
   },
   Auto {
      view:  AutoView,
      state: AutoState,
   },
}

struct PersistedPrefs {
   mode:          CollectMode,
   message_count: usize,
   time_hours:    u64,
}

impl Default for PersistedPrefs {
   fn default() -> Self {
      Self {
         mode:          CollectMode::Count,
         message_count: 250,
         time_hours:    3,
      }
   }
}

const DIALOG_ROOT_TAG_BASE: u32 = 10_000;

thread_local! {
   static REGS: RefCell<Registrations> = RefCell::new(Registrations::default());
   static DIALOG: RefCell<ActiveDialog> = const { RefCell::new(ActiveDialog::None) };
   static DASH_STATE: RefCell<Option<DashboardState>> = const { RefCell::new(None) };
   static HISTORY: RefCell<Vec<SummaryResult>> = const { RefCell::new(Vec::new()) };
   static AUTO_RULES: RefCell<Vec<AutoRule>> = const { RefCell::new(Vec::new()) };
   static AUTO_BUFFERS: RefCell<HashMap<u64, Vec<ChatMessage>>> = RefCell::new(HashMap::new());
   static AUTO_DIRTY_BUFFERS: RefCell<HashSet<u64>> = RefCell::new(HashSet::new());
   static NEXT_ROOT_SEQ: Cell<u32> = const { Cell::new(0) };
   static BUSY: Cell<bool> = const { Cell::new(false) };
   static AUTO_BUSY: Cell<bool> = const { Cell::new(false) };
   static WEBHOOK_BUSY: Cell<bool> = const { Cell::new(false) };
   static CANCELLED: Cell<bool> = const { Cell::new(false) };
}

fn next_dialog_root_tag() -> u32 {
   let seq = NEXT_ROOT_SEQ.get().wrapping_add(1) % 10_000;
   NEXT_ROOT_SEQ.set(seq);
   DIALOG_ROOT_TAG_BASE + seq
}

fn local_offset_sec(at_ms: u64) -> i32 {
   host::local_offset(at_ms).unwrap_or(0)
}

fn header_button_component(busy: bool) -> Component {
   Component::Button(Button {
      label:    if busy { "Summarizing…" } else { "Summarize" }.to_owned(),
      icon:     Some(Icon::Mana(if busy { "PaperClock" } else { "Book" }.to_owned())),
      style:    ButtonStyle::Icon,
      active:   busy,
      disabled: false,
   })
}

fn set_busy(busy: bool) {
   BUSY.set(busy);
   REGS.with_borrow(|r| {
      if let Some(hb) = &r.header_btn {
         let _ = hb.node.update(&header_button_component(busy));
      }
   });
   let has_history = HISTORY.with_borrow(|h| !h.is_empty());
   DASH_STATE.with_borrow_mut(|st| {
      if let Some(s) = st {
         s.busy = busy;
         s.has_history = has_history;
      }
   });
   DIALOG.with_borrow_mut(|dlg| {
      if let ActiveDialog::Dashboard(view) = dlg {
         DASH_STATE.with_borrow(|st| {
            if let Some(s) = st {
               set_dashboard_busy(view, s);
            }
         });
      }
   });
}

fn resolve_guild_label(meta: &ChannelMeta) -> String {
   if meta.guild_id.is_some() {
      if meta.guild_name.trim().is_empty() {
         "Server".to_owned()
      } else {
         meta.guild_name.clone()
      }
   } else {
      "Direct Messages".to_owned()
   }
}

fn load_auto_rules() -> Vec<AutoRule> {
   let Some(raw) = storage::get(AUTO_RULES_STORAGE_KEY) else {
      return Vec::new();
   };
   let Some(arr) = JsonValue::parse(&raw) else {
      return Vec::new();
   };
   let mut out = Vec::new();
   for entry in arr.items() {
      let Some(channel_id) = entry.get("channelId").and_then(|v| v.unsigned()) else { continue };
      let channel_title = entry
         .get("channelTitle")
         .and_then(|v| v.text())
         .unwrap_or_else(|| format!("#channel-{channel_id}"));
      let guild_name = entry
         .get("guildName")
         .and_then(|v| v.text())
         .unwrap_or_default();
      let enabled = entry.get("enabled").and_then(|v| v.boolean()).unwrap_or(false);
      let trigger_kind = entry
         .get("triggerKind")
         .and_then(|v| v.text())
         .and_then(|s| AutoTriggerKind::parse(&s))
         .unwrap_or(AutoTriggerKind::Messages);
      let raw_mins = entry
         .get("intervalMinutes")
         .and_then(|v| v.unsigned())
         .or_else(|| entry.get("intervalHours").and_then(|v| v.unsigned()).map(|h| h * 60))
         .unwrap_or(180);
      let interval_minutes = ((raw_mins.clamp(60, 1440) + 30) / 60).clamp(1, 24) * 60;
      let message_threshold = entry
         .get("messageThreshold")
         .and_then(|v| v.unsigned())
         .unwrap_or(100)
         .clamp(100, 500) as usize;
      let webhook_tab = entry
         .get("webhookTab")
         .and_then(|v| v.text())
         .and_then(|s| SummaryFormat::parse(&s));
      let last_run_at = entry.get("lastRunAt").and_then(|v| v.unsigned()).unwrap_or(0);
      out.push(AutoRule {
         channel_id,
         channel_title,
         guild_name,
         enabled,
         trigger_kind,
         interval_minutes,
         message_threshold,
         webhook_tab,
         last_run_at,
      });
   }
   out.truncate(MAX_AUTO_RULES);
   out
}

fn save_auto_rules(rules: &[AutoRule]) {
   let mut out = String::from("[");
   for (i, r) in rules.iter().take(MAX_AUTO_RULES).enumerate() {
      if i > 0 {
         out.push(',');
      }
      let wh = match r.webhook_tab {
         Some(f) => json_escape(f.as_str()),
         None => "null".to_owned(),
      };
      out.push_str(&format!(
         "{{\"channelId\":\"{}\",\"channelTitle\":{},\"guildName\":{},\"enabled\":{},\"triggerKind\":{},\"intervalMinutes\":{},\"messageThreshold\":{},\"webhookTab\":{wh},\"lastRunAt\":{}}}",
         r.channel_id,
         json_escape(&r.channel_title),
         json_escape(&r.guild_name),
         r.enabled,
         json_escape(r.trigger_kind.as_str()),
         r.interval_minutes,
         r.message_threshold,
         r.last_run_at,
      ));
   }
   out.push(']');
   let _ = storage::set(AUTO_RULES_STORAGE_KEY, &out);
}

fn auto_buffer_key(channel_id: u64) -> String {
   format!("autoBuf:{channel_id}")
}

fn serialize_author_compact(a: &Author) -> String {
   let gn = match &a.global_name {
      Some(s) => json_escape(s),
      None => "null".to_owned(),
   };
   format!("[\"{}\",{},{gn}]", a.id, json_escape(&a.username))
}

fn parse_author_compact(val: &JsonValue) -> Option<Author> {
   let items = val.items();
   let id = items.first()?.unsigned()?;
   let username = items.get(1)?.text()?;
   let global_name = items.get(2).and_then(|v| v.text());
   Some(Author {
      id,
      username,
      global_name,
      bot: false,
   })
}

fn save_auto_buffer(channel_id: u64, list: &[ChatMessage]) {
   let key = auto_buffer_key(channel_id);
   if list.is_empty() {
      storage::delete(&key);
      return;
   }
   let start = list.len().saturating_sub(MAX_BUFFER_PER_CHANNEL);
   let mut out = String::from("[");
   for (i, m) in list[start..].iter().enumerate() {
      if i > 0 {
         out.push(',');
      }
      out.push_str(&format!(
         "{{\"id\":\"{}\",\"k\":{},\"ts\":{},\"c\":{}",
         m.id,
         m.kind,
         m.timestamp_ms,
         json_escape(&m.content),
      ));
      if let Some(a) = &m.author {
         out.push_str(",\"a\":");
         out.push_str(&serialize_author_compact(a));
      }
      if !m.attachments.is_empty() {
         out.push_str(",\"at\":[");
         for (j, att) in m.attachments.iter().enumerate() {
            if j > 0 {
               out.push(',');
            }
            let desc = match &att.description {
               Some(d) => json_escape(d),
               None => "null".to_owned(),
            };
            out.push_str(&format!("[{},{desc}]", json_escape(&att.filename)));
         }
         out.push(']');
      }
      if !m.embeds.is_empty() {
         out.push_str(",\"em\":[");
         for (j, em) in m.embeds.iter().enumerate() {
            if j > 0 {
               out.push(',');
            }
            let t = match &em.title {
               Some(s) => json_escape(s),
               None => "null".to_owned(),
            };
            let d = match &em.description {
               Some(s) => json_escape(s),
               None => "null".to_owned(),
            };
            out.push_str(&format!("[{t},{d}]"));
         }
         out.push(']');
      }
      if !m.stickers.is_empty() {
         out.push_str(",\"st\":[");
         for (j, s) in m.stickers.iter().enumerate() {
            if j > 0 {
               out.push(',');
            }
            out.push_str(&json_escape(s));
         }
         out.push(']');
      }
      if !m.forwarded_contents.is_empty() {
         out.push_str(",\"fw\":[");
         for (j, s) in m.forwarded_contents.iter().enumerate() {
            if j > 0 {
               out.push(',');
            }
            out.push_str(&json_escape(s));
         }
         out.push(']');
      }
      if let Some(ri) = m.reply_to_id {
         out.push_str(&format!(",\"ri\":\"{ri}\""));
      }
      if let Some(ra) = &m.referenced_author {
         out.push_str(",\"ra\":");
         out.push_str(&serialize_author_compact(ra));
      }
      out.push('}');
   }
   out.push(']');
   let _ = storage::set(&key, &out);
}

fn load_auto_buffers(rules: &[AutoRule]) -> HashMap<u64, Vec<ChatMessage>> {
   let mut map = HashMap::new();
   for rule in rules.iter().filter(|r| r.enabled) {
      let Some(raw) = storage::get(&auto_buffer_key(rule.channel_id)) else {
         continue;
      };
      let Some(arr) = JsonValue::parse(&raw) else {
         continue;
      };
      let mut list = Vec::new();
      for entry in arr.items() {
         let Some(id) = entry.get("id").and_then(|v| v.unsigned()) else { continue };
         let kind = entry.get("k").and_then(|v| v.unsigned()).unwrap_or(0) as u8;
         let timestamp_ms = entry.get("ts").and_then(|v| v.unsigned()).unwrap_or(0);
         let content = entry.get("c").and_then(|v| v.text()).unwrap_or_default();
         let author = entry.get("a").and_then(|v| parse_author_compact(&v));
         let attachments = entry
            .get("at")
            .map(|a| {
               a.items()
                  .into_iter()
                  .filter_map(|pair| {
                     let p = pair.items();
                     Some(ChatAttachment {
                        filename:    p.first()?.text()?,
                        description: p.get(1).and_then(|v| v.text()),
                     })
                  })
                  .collect()
            })
            .unwrap_or_default();
         let embeds = entry
            .get("em")
            .map(|e| {
               e.items()
                  .into_iter()
                  .map(|pair| {
                     let p = pair.items();
                     ChatEmbed {
                        title:       p.first().and_then(|v| v.text()),
                        description: p.get(1).and_then(|v| v.text()),
                     }
                  })
                  .collect()
            })
            .unwrap_or_default();
         let stickers = entry
            .get("st")
            .map(|s| s.items().into_iter().filter_map(|v| v.text()).collect())
            .unwrap_or_default();
         let forwarded_contents = entry
            .get("fw")
            .map(|f| f.items().into_iter().filter_map(|v| v.text()).collect())
            .unwrap_or_default();
         let reply_to_id = entry.get("ri").and_then(|v| v.unsigned());
         let referenced_author = entry.get("ra").and_then(|v| parse_author_compact(&v));
         list.push(ChatMessage {
            id,
            kind,
            timestamp_ms,
            content,
            author,
            attachments,
            embeds,
            stickers,
            reactions: Vec::new(),
            poll: None,
            forwarded_contents,
            reply_to_id,
            referenced_author,
         });
      }
      if list.len() > MAX_BUFFER_PER_CHANNEL {
         let drop_n = list.len() - MAX_BUFFER_PER_CHANNEL;
         list.drain(0..drop_n);
      }
      if !list.is_empty() {
         map.insert(rule.channel_id, list);
      }
   }
   map
}

fn flush_dirty_auto_buffers() {
   let dirty: Vec<u64> = AUTO_DIRTY_BUFFERS.with_borrow_mut(|set| set.drain().collect());
   if dirty.is_empty() {
      return;
   }
   AUTO_BUFFERS.with_borrow(|buffers| {
      for ch_id in dirty {
         match buffers.get(&ch_id) {
            Some(list) => save_auto_buffer(ch_id, list),
            None => storage::delete(&auto_buffer_key(ch_id)),
         }
      }
   });
}

fn upsert_auto_rule(rule: &AutoRule) -> Result<(), String> {
   AUTO_RULES.with_borrow_mut(|rules| {
      if let Some(existing) = rules.iter_mut().find(|r| r.channel_id == rule.channel_id) {
         if !rule.enabled {
            AUTO_BUFFERS.with_borrow_mut(|b| b.remove(&rule.channel_id));
            AUTO_DIRTY_BUFFERS.with_borrow_mut(|d| {
               d.remove(&rule.channel_id);
            });
            storage::delete(&auto_buffer_key(rule.channel_id));
         }
         *existing = rule.clone();
      } else if rule.enabled {
         let active_count = rules.iter().filter(|r| r.enabled).count();
         if active_count >= MAX_AUTO_RULES {
            return Err(format!("Up to {MAX_AUTO_RULES} auto-summarize channels allowed."));
         }
         rules.push(rule.clone());
      }
      // Clean out disabled rules when list grows
      rules.retain(|r| r.enabled);
      save_auto_rules(rules);
      Ok(())
   })
}

async fn open_auto_manager(focus_channel: Option<u64>) {
   // Backfill missing guild names on legacy saved rules from local cache
   let missing_rule_channels: Vec<u64> = AUTO_RULES.with_borrow(|rules| {
      rules
         .iter()
         .filter(|r| r.enabled && r.guild_name.trim().is_empty())
         .map(|r| r.channel_id)
         .collect()
   });
   if !missing_rule_channels.is_empty() {
      let mut resolved: HashMap<u64, String> = HashMap::new();
      for ch_id in missing_rule_channels {
         let meta = load_channel_metadata(ch_id, &[]).await;
         resolved.insert(ch_id, resolve_guild_label(&meta));
      }
      AUTO_RULES.with_borrow_mut(|rules| {
         for r in rules.iter_mut() {
            if let Some(g) = resolved.get(&r.channel_id) {
               r.guild_name = g.clone();
            }
         }
         save_auto_rules(rules);
      });
   }

   let mut entries: Vec<AutoChannelEntry> = AUTO_RULES.with_borrow(|rules| {
      AUTO_BUFFERS.with_borrow(|buffers| {
         rules
            .iter()
            .filter(|r| r.enabled)
            .map(|r| AutoChannelEntry {
               buffered_count: buffers.get(&r.channel_id).map_or(0, Vec::len),
               rule:           r.clone(),
            })
            .collect()
      })
   });

   let mut selected = 0usize;
   if let Some(ch_id) = focus_channel {
      if let Some(pos) = entries.iter().position(|e| e.rule.channel_id == ch_id) {
         selected = pos;
      } else {
         let meta = load_channel_metadata(ch_id, &[]).await;
         let channel_title = if meta.guild_id.is_some() {
            format!("#{}", meta.channel_name)
         } else {
            meta.channel_name.clone()
         };
         let guild_name = resolve_guild_label(&meta);
         let mut rule = AutoRule::default_for(ch_id, channel_title, guild_name);
         rule.last_run_at = host::now();
         let buffered_count = AUTO_BUFFERS.with_borrow(|b| b.get(&ch_id).map_or(0, Vec::len));
         entries.insert(0, AutoChannelEntry {
            rule,
            buffered_count,
         });
         selected = 0;
      }
   }

   let has_webhook = is_discord_webhook_url(&PluginSettings::load().webhook_url);
   let state = AutoState {
      entries,
      selected,
      has_webhook,
   };
   let root_tag = next_dialog_root_tag();
   match open_auto_dialog(root_tag, &state) {
      Ok(view) => DIALOG.set(ActiveDialog::Auto { view, state }),
      Err(err) => toast(&format!("Could not open Auto-Summarize: {err}")),
   }
}

async fn run_auto_summary(channel_id: u64) {
   if BUSY.get() || AUTO_BUSY.replace(true) {
      return;
   }
   let rule = AUTO_RULES.with_borrow(|rules| {
      rules
         .iter()
         .find(|r| r.channel_id == channel_id && r.enabled)
         .cloned()
   });
   let Some(rule) = rule else {
      AUTO_BUSY.set(false);
      return;
   };
   let cfg = PluginSettings::load();
   if cfg.api_key.trim().is_empty() {
      AUTO_BUSY.set(false);
      return;
   }
   let messages = AUTO_BUFFERS.with_borrow_mut(|b| b.remove(&channel_id).unwrap_or_default());
   AUTO_DIRTY_BUFFERS.with_borrow_mut(|d| {
      d.remove(&channel_id);
   });
   storage::delete(&auto_buffer_key(channel_id));
   if messages.is_empty() {
      AUTO_BUSY.set(false);
      return;
   }

   let meta = load_channel_metadata(channel_id, &messages).await;
   let language = resolve_target_language(&cfg).await;
   let now = host::now();
   let offset = local_offset_sec(now);
   let segments = split_by_span(&messages, offset);

   let mut tagged_ctx = TaggedLogContext::new(&meta);
   let (chat_log, counted, msg_refs) = build_chat_log(&segments, &mut tagged_ctx, offset);
   if counted == 0 || chat_log.trim().is_empty() {
      AUTO_BUSY.set(false);
      return;
   }

   let model = cfg.active_model();
   let generated = generate_all_tabs_with_auto_chunking(
      &cfg.api_key,
      &model,
      &chat_log,
      &language,
      &cfg.custom_prompt,
      || false,
      |_, _| {},
   )
   .await;

   let raw_all = match generated {
      Ok(r) => r,
      Err(err) => {
         log::write(Level::Warn, &format!("auto-summary failed for {channel_id}: {err}"));
         // Put messages back so they aren't lost on transient API error
         AUTO_BUFFERS.with_borrow_mut(|b| {
            let entry = b.entry(channel_id).or_default();
            let mut combined = messages;
            combined.append(entry);
            if combined.len() > MAX_BUFFER_PER_CHANNEL {
               let drop_n = combined.len() - MAX_BUFFER_PER_CHANNEL;
               combined.drain(0..drop_n);
            }
            *entry = combined;
         });
         AUTO_DIRTY_BUFFERS.with_borrow_mut(|d| {
            d.insert(channel_id);
         });
         AUTO_BUSY.set(false);
         return;
      },
   };

   let raw_variants = parse_all_tabs_response(&raw_all);
   let variants: Vec<(SummaryFormat, String)> = raw_variants
      .into_iter()
      .map(|(fmt, body)| {
         let with_mentions = tagged_ctx.people_tags.resolve(&body);
         let resolved = msg_refs.resolve(&with_mentions, meta.guild_id, channel_id);
         (fmt, resolved)
      })
      .collect();

   let (initial_fmt, initial_summary) = variants
      .first()
      .cloned()
      .unwrap_or_else(|| (SummaryFormat::Topics, raw_all));

   let (first_ts, last_ts) = time_range_bounds(&messages);
   let finished_at = host::now();
   if let Some(last_msg) = messages.last() {
      save_channel_checkpoint(channel_id, last_msg.id, finished_at);
   }

   AUTO_RULES.with_borrow_mut(|rules| {
      if let Some(r) = rules.iter_mut().find(|r| r.channel_id == channel_id) {
         r.last_run_at = finished_at;
         save_auto_rules(rules);
      }
   });

   let mut names_map: HashMap<u64, String> = HashMap::new();
   for msg in &messages {
      if let Some(a) = &msg.author {
         names_map.insert(a.id, meta.display_name(Some(a)));
      }
      if let Some(a) = &msg.referenced_author {
         names_map.insert(a.id, meta.display_name(Some(a)));
      }
   }
   for &uid in meta.user_by_id.keys() {
      names_map.entry(uid).or_insert_with(|| meta.display_name_by_id(uid));
   }

   let channel_title = if meta.guild_id.is_some() {
      format!("#{}", meta.channel_name)
   } else {
      meta.channel_name.clone()
   };

   let mut result = SummaryResult {
      id: finished_at,
      channel_id,
      channel_title: channel_title.clone(),
      guild_name: resolve_guild_label(&meta),
      format: initial_fmt,
      summary: initial_summary,
      variants,
      message_count: messages.len(),
      first_ts,
      last_ts,
      created_at: finished_at,
      names: names_map.into_iter().collect(),
   };

   push_history(result.clone());

   if let Some(wh_fmt) = rule.webhook_tab
      && is_discord_webhook_url(&cfg.webhook_url)
   {
      let _ = result.select_variant(wh_fmt);
      let author = (!result.guild_name.is_empty() && result.guild_name != "Direct Messages")
         .then_some(result.guild_name.as_str());
      let title = format!("{} · {}", result.channel_title, result.format.label());
      let footer = webhook_footer_text(&result, offset);
      if let Err(err) = send_to_webhook(
         &cfg.webhook_url,
         author,
         &title,
         &result.summary,
         &footer,
         cfg.webhook_mentions,
         |id| result.name_of(id),
      )
      .await
      {
         log::write(Level::Warn, &format!("auto-webhook failed: {err}"));
      }
   }

   notify(
      &format!("Auto Summary — {channel_title}"),
      Some(&format!("{} messages saved to History.", result.message_count)),
      false,
   );

   AUTO_BUSY.set(false);
}

fn load_history() -> Vec<SummaryResult> {
   let Some(raw) = storage::get(HISTORY_STORAGE_KEY) else {
      return Vec::new();
   };
   let Some(arr) = JsonValue::parse(&raw) else {
      return Vec::new();
   };
   let mut out = Vec::new();
   for entry in arr.items() {
      let Some(id) = entry.get("id").and_then(|v| v.unsigned()) else { continue };
      let channel_id = entry.get("channelId").and_then(|v| v.unsigned()).unwrap_or(0);
      let channel_title = entry
         .get("channelTitle")
         .and_then(|v| v.text())
         .or_else(|| entry.get("channelName").and_then(|v| v.text()).map(|n| format!("#{n}")))
         .unwrap_or_default();
      let format = entry
         .get("format")
         .and_then(|v| v.text())
         .and_then(|s| SummaryFormat::parse(&s))
         .unwrap_or(SummaryFormat::Topics);
      let summary = entry.get("summary").and_then(|v| v.text()).unwrap_or_default();
      let message_count = entry
         .get("messageCount")
         .and_then(|v| v.unsigned())
         .or_else(|| {
            entry
               .get("stats")
               .and_then(|s| s.get("messageCount"))
               .and_then(|v| v.unsigned())
         })
         .unwrap_or(0) as usize;
      let first_ts = entry
         .get("firstTs")
         .and_then(|v| v.unsigned())
         .or_else(|| {
            entry
               .get("stats")
               .and_then(|s| s.get("firstTimestamp"))
               .and_then(|v| v.unsigned())
         })
         .unwrap_or(0);
      let last_ts = entry
         .get("lastTs")
         .and_then(|v| v.unsigned())
         .or_else(|| {
            entry
               .get("stats")
               .and_then(|s| s.get("lastTimestamp"))
               .and_then(|v| v.unsigned())
         })
         .unwrap_or(0);
      let created_at = entry.get("createdAt").and_then(|v| v.unsigned()).unwrap_or(id);
      let names = entry
         .get("names")
         .map(|obj| {
            obj.entries()
               .into_iter()
               .filter_map(|(k, v)| Some((k.parse::<u64>().ok()?, v.text()?)))
               .collect()
         })
         .unwrap_or_default();

      let mut variants: Vec<(SummaryFormat, String)> = entry
         .get("variants")
         .map(|obj| {
            obj.entries()
               .into_iter()
               .filter_map(|(k, v)| Some((SummaryFormat::parse(&k)?, v.text()?)))
               .collect()
         })
         .unwrap_or_default();
      variants.sort_by_key(|(f, _)| {
         SummaryFormat::ALL
            .iter()
            .position(|x| x == f)
            .unwrap_or(usize::MAX)
      });
      if variants.is_empty() && !summary.is_empty() {
         variants.push((format, summary.clone()));
      }

      let guild_name = entry
         .get("guildName")
         .and_then(|v| v.text())
         .unwrap_or_default();

      out.push(SummaryResult {
         id,
         channel_id,
         channel_title,
         guild_name,
         format,
         summary,
         variants,
         message_count,
         first_ts,
         last_ts,
         created_at,
         names,
      });
   }
   out.truncate(HISTORY_LIMIT);
   out
}

fn save_history(items: &[SummaryResult]) {
   let mut out = String::from("[");
   for (i, item) in items.iter().take(HISTORY_LIMIT).enumerate() {
      if i > 0 {
         out.push(',');
      }
      let names: Vec<String> = item
         .names
         .iter()
         .map(|(uid, n)| format!("\"{uid}\":{}", json_escape(n)))
         .collect();
      let variants: Vec<String> = item
         .variants
         .iter()
         .map(|(f, text)| format!("\"{}\":{}", f.as_str(), json_escape(text)))
         .collect();
      out.push_str(&format!(
         "{{\"id\":\"{}\",\"channelId\":\"{}\",\"channelTitle\":{},\"guildName\":{},\"format\":{},\"summary\":{},\"variants\":{{{}}},\"messageCount\":{},\"firstTs\":{},\"lastTs\":{},\"createdAt\":{},\"names\":{{{}}}}}",
         item.id,
         item.channel_id,
         json_escape(&item.channel_title),
         json_escape(&item.guild_name),
         json_escape(item.format.as_str()),
         json_escape(&item.summary),
         variants.join(","),
         item.message_count,
         item.first_ts,
         item.last_ts,
         item.created_at,
         names.join(","),
      ));
   }
   out.push(']');
   let _ = storage::set(HISTORY_STORAGE_KEY, &out);
}

fn push_history(item: SummaryResult) {
   HISTORY.with_borrow_mut(|list| {
      list.insert(0, item);
      list.truncate(HISTORY_LIMIT);
      save_history(list);
   });
}

async fn show_history(selected: usize) {
   // Backfill missing guild names on legacy saved history items from local cache
   let missing_channels: Vec<u64> = HISTORY.with_borrow(|list| {
      let mut ids = Vec::new();
      for item in list {
         if item.guild_name.trim().is_empty() && !ids.contains(&item.channel_id) {
            ids.push(item.channel_id);
         }
      }
      ids
   });
   if !missing_channels.is_empty() {
      let mut resolved: HashMap<u64, String> = HashMap::new();
      for ch_id in missing_channels {
         let meta = load_channel_metadata(ch_id, &[]).await;
         resolved.insert(ch_id, resolve_guild_label(&meta));
      }
      HISTORY.with_borrow_mut(|list| {
         for item in list.iter_mut() {
            if item.guild_name.trim().is_empty()
               && let Some(g) = resolved.get(&item.channel_id)
            {
               item.guild_name = g.clone();
            }
         }
         save_history(list);
      });
   }

   let items = HISTORY.with_borrow(Clone::clone);
   let sel = if items.is_empty() { 0 } else { selected.min(items.len() - 1) };
   let offset = local_offset_sec(host::now());
   let has_webhook = is_discord_webhook_url(&PluginSettings::load().webhook_url);
   let root_tag = next_dialog_root_tag();
   match open_history_dialog(root_tag, &items, sel, offset, has_webhook) {
      Ok(view) => DIALOG.set(ActiveDialog::History {
         view,
         selected: sel,
      }),
      Err(err) => toast(&format!("Could not open history: {err}")),
   }
}

fn show_result(result: SummaryResult, from_history: bool) {
   let offset = local_offset_sec(host::now());
   let has_webhook = is_discord_webhook_url(&PluginSettings::load().webhook_url);
   let root_tag = next_dialog_root_tag();
   match open_result_dialog(root_tag, &result, offset, from_history, has_webhook) {
      Ok(view) => DIALOG.set(ActiveDialog::Result { view, result }),
      Err(err) => toast(&format!("Could not open summary: {err}")),
   }
}

fn webhook_footer_text(result: &SummaryResult, offset_sec: i32) -> String {
   if result.first_ts > 0 && result.last_ts > 0 {
      format!(
         "{} messages · {}–{}",
         result.message_count,
         format_clock(result.first_ts, offset_sec),
         format_clock(result.last_ts, offset_sec)
      )
   } else {
      format!("{} messages", result.message_count)
   }
}

async fn send_result_to_webhook(result: &SummaryResult) {
   if WEBHOOK_BUSY.replace(true) {
      return;
   }
   let cfg = PluginSettings::load();
   let author = (!result.guild_name.is_empty() && result.guild_name != "Direct Messages")
      .then_some(result.guild_name.as_str());
   let title = format!("{} · {}", result.channel_title, result.format.label());
   let offset = local_offset_sec(result.created_at);
   let footer = webhook_footer_text(result, offset);
   toast("Sending to webhook…");
   let outcome = send_to_webhook(
      &cfg.webhook_url,
      author,
      &title,
      &result.summary,
      &footer,
      cfg.webhook_mentions,
      |id| result.name_of(id),
   )
   .await;
   WEBHOOK_BUSY.set(false);
   match outcome {
      Ok(()) => toast("Sent to webhook."),
      Err(err) => notify("Webhook Error", Some(&err), false),
   }
}

fn load_prefs() -> PersistedPrefs {
   let mut p = PersistedPrefs::default();
   let Some(raw) = storage::get(PREFS_STORAGE_KEY) else {
      return p;
   };
   let Some(val) = JsonValue::parse(&raw) else {
      return p;
   };
   if let Some(m) = val.get("mode").and_then(|v| v.text()).and_then(|s| CollectMode::parse(&s)) {
      p.mode = m;
   }
   if let Some(c) = val.get("messageCount").and_then(|v| v.unsigned()) {
      p.message_count = (c as usize).clamp(100, 2000);
   } else if let Some(ci) = val.get("countIndex").and_then(|v| v.unsigned()) {
      p.message_count = MESSAGE_COUNTS[(ci as usize).min(MESSAGE_COUNTS.len() - 1)];
   }
   if let Some(h) = val.get("timeHours").and_then(|v| v.unsigned()) {
      p.time_hours = h.clamp(1, 24);
   } else if let Some(ti) = val.get("timeIndex").and_then(|v| v.unsigned()) {
      p.time_hours = TIME_RANGES[(ti as usize).min(TIME_RANGES.len() - 1)];
   }
   p
}

fn save_prefs(st: &DashboardState) {
   let json = format!(
      "{{\"mode\":{},\"messageCount\":{},\"timeHours\":{}}}",
      json_escape(st.mode.as_str()),
      st.message_count,
      st.time_hours,
   );
   let _ = storage::set(PREFS_STORAGE_KEY, &json);
}

fn define_plugin_settings() {
   let specs = vec![
      SettingSpec {
         key:         "apiKey".to_owned(),
         title:       "Gemini API Key".to_owned(),
         description: Some("Get a key at Google AI Studio (aistudio.google.com).".to_owned()),
         kind:        SettingKind::Secret(String::new()),
      },
      SettingSpec {
         key:         "apiModel".to_owned(),
         title:       "Gemini Model".to_owned(),
         description: Some(format!("Leave empty for default ({DEFAULT_GEMINI_MODEL}).")),
         kind:        SettingKind::Text(String::new()),
      },
      SettingSpec {
         key:         "testApiKey".to_owned(),
         title:       "Test API Key".to_owned(),
         description: Some("Verify your Gemini API key and model.".to_owned()),
         kind:        SettingKind::Button(Some(Icon::Mana("Sparkles".to_owned()))),
      },
      SettingSpec {
         key:         "language".to_owned(),
         title:       "Language".to_owned(),
         description: Some("Language used for generated summaries.".to_owned()),
         kind:        SettingKind::Select(SettingSelect {
            options: vec![
               SettingChoice { value: "auto".to_owned(), label: "Discord language".to_owned() },
               SettingChoice { value: "Korean".to_owned(), label: "한국어 (Korean)".to_owned() },
               SettingChoice { value: "English".to_owned(), label: "English".to_owned() },
               SettingChoice { value: "Japanese".to_owned(), label: "日本語 (Japanese)".to_owned() },
               SettingChoice { value: "Chinese".to_owned(), label: "中文 (Chinese)".to_owned() },
               SettingChoice { value: "French".to_owned(), label: "Français".to_owned() },
               SettingChoice { value: "German".to_owned(), label: "Deutsch".to_owned() },
               SettingChoice { value: "Spanish".to_owned(), label: "Español".to_owned() },
               SettingChoice { value: "Russian".to_owned(), label: "Русский".to_owned() },
            ],
            default: "auto".to_owned(),
         }),
      },
      SettingSpec {
         key:         "webhookUrl".to_owned(),
         title:       "Discord Webhook URL".to_owned(),
         description: Some("Optional Discord webhook URL to enable the Send to Webhook button.".to_owned()),
         kind:        SettingKind::Secret(String::new()),
      },
      SettingSpec {
         key:         "webhookMentions".to_owned(),
         title:       "Webhook User Format".to_owned(),
         description: Some("How user names appear in Discord webhook embeds.".to_owned()),
         kind:        SettingKind::Select(SettingSelect {
            options: vec![
               SettingChoice { value: "mentions".to_owned(), label: "Mentions (@user)".to_owned() },
               SettingChoice { value: "bold".to_owned(), label: "Bold names (**name**)".to_owned() },
            ],
            default: "mentions".to_owned(),
         }),
      },
      SettingSpec {
         key:         "customPrompt".to_owned(),
         title:       "Custom Prompt".to_owned(),
         description: Some("Optional extra instructions applied to summaries.".to_owned()),
         kind:        SettingKind::Text(String::new()),
      },
      SettingSpec {
         key:         "manageAuto".to_owned(),
         title:       "Manage Auto-Summarize Channels".to_owned(),
         description: Some("Configure automatic summaries per channel.".to_owned()),
         kind:        SettingKind::Button(Some(Icon::Mana("PaperClock".to_owned()))),
      },
   ];
   settings::define(&specs);

   settings::define_shortcuts(&[settings::Shortcut {
      key:         "openDashboard".to_owned(),
      title:       "Open Summarize Dialog".to_owned(),
      description: Some("Opens Summarize for the current channel.".to_owned()),
      default:     settings::Keys {
         key:   "s".to_owned(),
         ctrl:  false,
         shift: true,
         alt:   true,
      },
   }]);
}

async fn open_dashboard_for_channel(channel_id: u64) {
   let prefs = load_prefs();
   let meta = load_channel_metadata(channel_id, &[]).await;
   let unread = read_channel_unread_state(channel_id).await;
   let offset = local_offset_sec(host::now());

   let subtitle = if meta.guild_id.is_some() {
      format!("#{} · {}", meta.channel_name, meta.guild_name)
   } else {
      meta.channel_name.clone()
   };
   let last_summary_time =
      get_channel_checkpoint(channel_id).map(|cp| format_clock(cp.summarized_at, offset));

   let state = DashboardState {
      channel_id,
      subtitle,
      has_unread: unread.has_unread,
      unread_mentions: unread.mention_count,
      last_summary_time,
      has_history: HISTORY.with_borrow(|h| !h.is_empty()),
      mode: prefs.mode,
      message_count: prefs.message_count,
      time_hours: prefs.time_hours,
      busy: BUSY.get(),
      progress_value: 0.0,
      status_text: String::new(),
   };

   let root_tag = next_dialog_root_tag();
   match open_dashboard(root_tag, &state) {
      Ok(view) => {
         DASH_STATE.set(Some(state));
         DIALOG.set(ActiveDialog::Dashboard(view));
      },
      Err(err) => toast(&format!("Could not open Summarize: {err}")),
   }
}

fn push_progress(value: f32, msg: &str) {
   DASH_STATE.with_borrow_mut(|st| {
      if let Some(s) = st {
         s.progress_value = value;
         s.status_text = msg.to_owned();
      }
   });
   DIALOG.with_borrow_mut(|dlg| {
      if let ActiveDialog::Dashboard(view) = dlg {
         update_dashboard_progress(view, value, msg);
      }
   });
}

async fn resolve_target_language(cfg: &PluginSettings) -> String {
   let lang = cfg.language.trim();
   if lang.is_empty() || lang.eq_ignore_ascii_case("auto") {
      let locale = get_discord_locale().await;
      language_name(&locale).to_owned()
   } else {
      lang.to_owned()
   }
}

async fn run_summary_flow(channel_id: u64, mode: CollectMode, limit: usize, hours: u64) {
   if BUSY.get() {
      toast("Already summarizing.");
      return;
   }
   let cfg = PluginSettings::load();
   if cfg.api_key.trim().is_empty() {
      notify(
         "Gemini API Key Missing",
         Some("Add your key in Sunbird Plugin Settings → Chat Summaries."),
         false,
      );
      return;
   }

   CANCELLED.set(false);
   set_busy(true);

   let resolved_stop = match mode {
      CollectMode::Unread => read_channel_unread_state(channel_id).await.ack_message_id,
      CollectMode::SinceLast => get_channel_checkpoint(channel_id).map(|cp| cp.last_msg_id),
      CollectMode::Count | CollectMode::Time => None,
   };

   push_progress(0.05, "Collecting messages…");

   let params = CollectParams {
      channel_id,
      mode,
      limit,
      hours,
      stop_at_message_id: resolved_stop,
      include_stop: false,
   };

   let outcome = collect_channel_messages(
      &params,
      || CANCELLED.get(),
      |collected, total_hint, wait_note| {
         let frac = match total_hint {
            Some(tot) if tot > 0 => 0.05 + 0.45 * ((collected as f32) / (tot as f32)).min(1.0),
            _ => (0.10 + (collected as f32) / 1000.0).min(0.48),
         };
         let text = match (total_hint, wait_note) {
            (_, Some(note)) => format!("Collecting messages… ({collected}) · {note}"),
            (Some(tot), None) => format!("Collecting messages… ({collected} / {tot})"),
            (None, None) => format!("Collecting messages… ({collected})"),
         };
         push_progress(frac, &text);
      },
   )
   .await;

   let messages = match outcome {
      Ok(out) if out.cancelled => {
         set_busy(false);
         toast("Cancelled.");
         return;
      },
      Ok(out) if out.messages.is_empty() => {
         set_busy(false);
         toast("No messages found to summarize.");
         return;
      },
      Ok(out) => out.messages,
      Err(err) => {
         set_busy(false);
         notify("Summarize Failed", Some(&err), false);
         return;
      },
   };

   push_progress(0.55, "Preparing summary…");
   let meta = load_channel_metadata(channel_id, &messages).await;
   let language = resolve_target_language(&cfg).await;
   let now = host::now();
   let offset = local_offset_sec(now);

   let segments = if mode == CollectMode::Time {
      split_into_segments(&messages, hours, now, offset)
   } else {
      split_by_span(&messages, offset)
   };

   let mut tagged_ctx = TaggedLogContext::new(&meta);
   let (chat_log, counted, msg_refs) = build_chat_log(&segments, &mut tagged_ctx, offset);
   if counted == 0 || chat_log.trim().is_empty() {
      set_busy(false);
      toast("No readable conversation messages found.");
      return;
   }

   let model = cfg.active_model();
   let generated = generate_all_tabs_with_auto_chunking(
      &cfg.api_key,
      &model,
      &chat_log,
      &language,
      &cfg.custom_prompt,
      || CANCELLED.get(),
      |frac, status| push_progress(frac, status),
   )
   .await;

   let raw_all = match generated {
      Ok(r) => r,
      Err(err) => {
         set_busy(false);
         if err == "Cancelled." {
            toast("Cancelled.");
         } else {
            notify("Summarize Failed", Some(&err), false);
         }
         return;
      },
   };

   let raw_variants = parse_all_tabs_response(&raw_all);
   let variants: Vec<(SummaryFormat, String)> = raw_variants
      .into_iter()
      .map(|(fmt, body)| {
         let with_mentions = tagged_ctx.people_tags.resolve(&body);
         let resolved = msg_refs.resolve(&with_mentions, meta.guild_id, channel_id);
         (fmt, resolved)
      })
      .collect();

   let (initial_fmt, initial_summary) = variants
      .first()
      .cloned()
      .unwrap_or_else(|| (SummaryFormat::Topics, raw_all));

   let (first_ts, last_ts) = time_range_bounds(&messages);
   let finished_at = host::now();
   if let Some(last_msg) = messages.last() {
      save_channel_checkpoint(channel_id, last_msg.id, finished_at);
      // Sync live auto-summarize buffer so manually summarized messages aren't summarized again
      AUTO_BUFFERS.with_borrow_mut(|buffers| {
         if let Some(list) = buffers.get_mut(&channel_id) {
            let before = list.len();
            list.retain(|m| m.id > last_msg.id);
            if list.len() != before {
               save_auto_buffer(channel_id, list);
               AUTO_DIRTY_BUFFERS.with_borrow_mut(|d| {
                  d.remove(&channel_id);
               });
            }
         }
      });
      AUTO_RULES.with_borrow_mut(|rules| {
         if let Some(r) = rules.iter_mut().find(|r| r.channel_id == channel_id && r.enabled) {
            r.last_run_at = finished_at;
            save_auto_rules(rules);
         }
      });
   }

   let mut names_map: HashMap<u64, String> = HashMap::new();
   for msg in &messages {
      if let Some(a) = &msg.author {
         names_map.insert(a.id, meta.display_name(Some(a)));
      }
      if let Some(a) = &msg.referenced_author {
         names_map.insert(a.id, meta.display_name(Some(a)));
      }
   }
   for &uid in meta.user_by_id.keys() {
      names_map.entry(uid).or_insert_with(|| meta.display_name_by_id(uid));
   }

   let channel_title = if meta.guild_id.is_some() {
      format!("#{}", meta.channel_name)
   } else {
      meta.channel_name.clone()
   };

   let result = SummaryResult {
      id: finished_at,
      channel_id,
      channel_title,
      guild_name: resolve_guild_label(&meta),
      format: initial_fmt,
      summary: initial_summary,
      variants,
      message_count: messages.len(),
      first_ts,
      last_ts,
      created_at: finished_at,
      names: names_map.into_iter().collect(),
   };

   push_history(result.clone());

   // Swap directly from Dashboard -> Result BEFORE clearing busy so Dashboard never flashes idle controls.
   show_result(result, false);
   set_busy(false);
}

fn format_copy_text(result: &SummaryResult) -> String {
   let body = result
      .summary
      .lines()
      .map(|line| {
         if is_segment_header(line) {
            let clean = line.trim().trim_start_matches('🕒').trim();
            format!("\n**{clean}**")
         } else if let Some((topic, _)) = parse_topic(line) {
            let safe = mentions_to_names(&topic, |id| result.name_of(id));
            format!("\n### {safe}")
         } else {
            mentions_to_names(line, |id| result.name_of(id))
         }
      })
      .collect::<Vec<_>>()
      .join("\n");
   format!("## {}\n{}", result.channel_title, body.trim())
}

struct ChatSummaries;

#[sunbird_sdk::plugin(
   grants: [gateway, discord_read, http],
   description: "Summarize Discord channels with Gemini AI in native Discord dialogs.",
   version: "1.1.0",
   author: "komi-juru",
   min_sunbird: "2026.12.19.2012",
)]
impl Plugin for ChatSummaries {
   async fn init() -> Result<(), String> {
      define_plugin_settings();
      HISTORY.set(load_history());
      let rules = load_auto_rules();
      AUTO_BUFFERS.set(load_auto_buffers(&rules));
      AUTO_RULES.set(rules);

      let mut regs = Registrations::default();

      if let Ok(btn) = Node::create(TAG_HEADER_BTN, &header_button_component(false)) {
         match mount(Slot::HeaderActions.name(), &btn) {
            Ok(mounted) => {
               regs.header_btn = Some(HeaderButton {
                  node:     btn,
                  _mounted: mounted,
               });
            },
            Err(err) => log::write(Level::Warn, &format!("mount header-actions: {err:?}")),
         }
      }

      regs.channel_menu = add_menu_action(
         TAG_MENU_CHANNEL,
         MenuTarget::Channel,
         &MessageAction {
            row:         UiChoice {
               label:  "Summarize Channel".to_owned(),
               icon:   Some(Icon::Mana("Book".to_owned())),
               danger: false,
            },
            priority:    10,
            conditional: false,
            children:    Vec::new(),
         },
      )
      .ok();

      regs.auto_menu = add_menu_action(
         TAG_MENU_AUTO,
         MenuTarget::Channel,
         &MessageAction {
            row:         UiChoice {
               label:  "Auto-Summarize".to_owned(),
               icon:   Some(Icon::Mana("PaperClock".to_owned())),
               danger: false,
            },
            priority:    11,
            conditional: false,
            children:    Vec::new(),
         },
      )
      .ok();

      regs.gw_messages = gateway::subscribe(
         TAG_GW_MESSAGE_CREATE,
         GatewayEvent::MessageCreate.name(),
         GatewayFilter {
            channel: None,
            guild:   None,
            author:  None,
         },
      )
      .ok();

      REGS.set(regs);
      host::defer(TAG_DEFER_AUTO_TICK, 0);
      Ok(())
   }

   async fn gateway_event(tag: u32, payload: &Payload) {
      if tag != TAG_GW_MESSAGE_CREATE {
         return;
      }
      let Some(channel_id) = payload.channel() else {
         return;
      };
      let rule = AUTO_RULES.with_borrow(|rules| {
         rules
            .iter()
            .find(|r| r.channel_id == channel_id && r.enabled)
            .cloned()
      });
      let Some(rule) = rule else {
         return;
      };
      let Some(msg) = parse_chat_message(&payload.json()) else {
         return;
      };
      if !is_conversation(&msg) {
         return;
      }
      let len = AUTO_BUFFERS.with_borrow_mut(|buffers| {
         let list = buffers.entry(channel_id).or_default();
         if list.last().is_some_and(|m| m.id == msg.id) {
            return list.len();
         }
         list.push(msg);
         if list.len() > MAX_BUFFER_PER_CHANNEL {
            list.remove(0);
         }
         list.len()
      });
      AUTO_DIRTY_BUFFERS.with_borrow_mut(|d| {
         d.insert(channel_id);
      });

      if rule.is_threshold_due(len) && !BUSY.get() && !AUTO_BUSY.get() {
         host::defer(TAG_DEFER_AUTO_RUN, channel_id);
      }
   }

   async fn deferred(tag: u32, id: u64) {
      match tag {
         TAG_DEFER_AUTO_RUN => {
            run_auto_summary(id).await;
         },
         TAG_DEFER_AUTO_TICK => {
            host::sleep(AUTO_TICK_MS).await;
            flush_dirty_auto_buffers();
            if !BUSY.get() && !AUTO_BUSY.get() {
               let now = host::now();
               let due_channel = AUTO_RULES.with_borrow(|rules| {
                  AUTO_BUFFERS.with_borrow(|buffers| {
                     rules.iter().find_map(|r| {
                        let count = buffers.get(&r.channel_id).map_or(0, Vec::len);
                        r.is_interval_due(now, count).then_some(r.channel_id)
                     })
                  })
               });
               if let Some(ch) = due_channel {
                  run_auto_summary(ch).await;
               }
            }
            host::defer(TAG_DEFER_AUTO_TICK, 0);
         },
         _ => {},
      }
   }

   async fn setting_pressed(key: String) {
      match key.as_str() {
         "testApiKey" => {
            toast("Testing Gemini API key…");
            match test_gemini_connection().await {
               Ok(msg) => notify("Gemini API Key Valid", Some(&msg), false),
               Err(err) => notify("Gemini API Test Failed", Some(&err), false),
            }
         },
         "openDashboard" => {
            if let Some(ch) = current_place().channel {
               open_dashboard_for_channel(ch).await;
            }
         },
         "manageAuto" => {
            open_auto_manager(None).await;
         },
         _ => {},
      }
   }

   async fn menu_action(tag: u32, _child: Option<u32>, target: MenuTarget, id: u64) {
      if target != MenuTarget::Channel {
         return;
      }
      match tag {
         TAG_MENU_CHANNEL => open_dashboard_for_channel(id).await,
         TAG_MENU_AUTO => open_auto_manager(Some(id)).await,
         _ => {},
      }
   }

   async fn ui_event(tag: u32, event: UiEvent, place: Place) {
      if tag == TAG_HEADER_BTN && matches!(event, UiEvent::Press) {
         if let Some(ch) = place.channel.or_else(|| current_place().channel) {
            open_dashboard_for_channel(ch).await;
         }
         return;
      }

      if matches!(event, UiEvent::Dismissed) {
         let matches_active = DIALOG.with_borrow(|d| match d {
            ActiveDialog::Dashboard(v) => v.root_tag == tag,
            ActiveDialog::Result { view, .. } => view.root_tag == tag,
            ActiveDialog::History { view, .. } => view.root_tag == tag,
            ActiveDialog::Auto { view, .. } => view.root_tag == tag,
            ActiveDialog::None => false,
         });
         if matches_active {
            DIALOG.set(ActiveDialog::None);
         }
         return;
      }

      match tag {
         TAG_DASH_MODE_SEG => {
            if let UiEvent::Input(val) = event
               && let Some(mode) = CollectMode::parse(&val)
            {
               DASH_STATE.with_borrow_mut(|st| {
                  if let Some(s) = st {
                     s.mode = mode;
                     save_prefs(s);
                     DIALOG.with_borrow_mut(|dlg| {
                        if let ActiveDialog::Dashboard(view) = dlg {
                           refresh_dashboard_scope(view, s);
                        }
                     });
                  }
               });
            }
         },
         t if (TAG_DASH_MODE_BTN_BASE..TAG_DASH_MODE_BTN_BASE + 4).contains(&t) => {
            if matches!(event, UiEvent::Press) {
               let idx = (t - TAG_DASH_MODE_BTN_BASE) as usize;
               if let Some(&mode) = CollectMode::ALL.get(idx) {
                  let ch = DASH_STATE.with_borrow_mut(|st| {
                     st.as_mut().map(|s| {
                        s.mode = mode;
                        save_prefs(s);
                        s.channel_id
                     })
                  });
                  if let Some(ch) = ch {
                     open_dashboard_for_channel(ch).await;
                  }
               }
            }
         },
         TAG_DASH_VALUE_SLIDER => {
            if let UiEvent::Input(val) = event
               && let Ok(num) = val.parse::<f32>()
            {
               DASH_STATE.with_borrow_mut(|st| {
                  if let Some(s) = st {
                     match s.mode {
                        CollectMode::Count => {
                           let snapped = ((num / 50.0).round() as usize) * 50;
                           s.message_count = snapped.clamp(100, 2000);
                        },
                        CollectMode::Time => {
                           s.time_hours = (num.round().max(1.0) as u64).clamp(1, 24);
                        },
                        _ => {},
                     }
                     save_prefs(s);
                     DIALOG.with_borrow(|dlg| {
                        if let ActiveDialog::Dashboard(view) = dlg {
                           update_dashboard_caption(view, s);
                        }
                     });
                  }
               });
            }
         },
         t if (TAG_DASH_VALUE_BTN_BASE..TAG_DASH_VALUE_BTN_BASE + 5).contains(&t) => {
            if matches!(event, UiEvent::Press) {
               let idx = (t - TAG_DASH_VALUE_BTN_BASE) as usize;
               DASH_STATE.with_borrow_mut(|st| {
                  if let Some(s) = st {
                     match s.mode {
                        CollectMode::Count => {
                           s.message_count = MESSAGE_COUNTS[idx.min(MESSAGE_COUNTS.len() - 1)];
                        },
                        CollectMode::Time => {
                           s.time_hours = TIME_RANGES[idx.min(TIME_RANGES.len() - 1)];
                        },
                        _ => {},
                     }
                     save_prefs(s);
                     DIALOG.with_borrow_mut(|dlg| {
                        if let ActiveDialog::Dashboard(view) = dlg {
                           refresh_dashboard_scope(view, s);
                        }
                     });
                  }
               });
            }
         },
         TAG_DASH_FOOTER_AUTO => {
            if matches!(event, UiEvent::Press) {
               let ch = DASH_STATE
                  .with_borrow(|st| st.as_ref().map(|s| s.channel_id))
                  .or_else(|| current_place().channel);
               open_auto_manager(ch).await;
            }
         },
         TAG_DASH_FOOTER_HISTORY => {
            if matches!(event, UiEvent::Press) {
               show_history(0).await;
            }
         },
         TAG_DASH_FOOTER_CANCEL => {
            if matches!(event, UiEvent::Press) {
               CANCELLED.set(true);
               toast("Cancelling…");
            }
         },
         TAG_DASH_FOOTER_RUN => {
            if matches!(event, UiEvent::Press) {
               let snap = DASH_STATE.with_borrow(Clone::clone);
               if let Some(s) = snap {
                  run_summary_flow(
                     s.channel_id,
                     s.mode,
                     s.message_count.clamp(100, 2000),
                     s.time_hours.clamp(1, 24),
                  )
                  .await;
               }
            }
         },
         TAG_RES_TABS => {
            if let UiEvent::Input(val) = event
               && let Some(target) = SummaryFormat::parse(&val)
            {
               DIALOG.with_borrow_mut(|dlg| {
                  if let ActiveDialog::Result { view, result } = dlg
                     && result.select_variant(target)
                  {
                     replace_result_body(view, result);
                  }
               });
            }
         },
         TAG_RES_FOOTER_HISTORY => {
            if matches!(event, UiEvent::Press) {
               show_history(0).await;
            }
         },
         TAG_RES_FOOTER_WEBHOOK => {
            if matches!(event, UiEvent::Press) {
               let res = DIALOG.with_borrow(|d| match d {
                  ActiveDialog::Result { result, .. } => Some(result.clone()),
                  _ => None,
               });
               if let Some(r) = res {
                  send_result_to_webhook(&r).await;
               }
            }
         },
         TAG_RES_FOOTER_COPY => {
            if matches!(event, UiEvent::Press) {
               DIALOG.with_borrow(|d| {
                  if let ActiveDialog::Result { result, .. } = d {
                     copy(&format_copy_text(result));
                     toast("Copied summary.");
                  }
               });
            }
         },
         TAG_HIST_VARIANT_TABS => {
            if let UiEvent::Input(val) = event
               && let Some(fmt) = SummaryFormat::parse(&val)
            {
               let offset = local_offset_sec(host::now());
               DIALOG.with_borrow_mut(|dlg| {
                  if let ActiveDialog::History { view, selected } = dlg {
                     let idx = *selected;
                     HISTORY.with_borrow_mut(|items| {
                        if let Some(item) = items.get_mut(idx)
                           && item.select_variant(fmt)
                        {
                           save_history(items);
                           select_history_item(view, items, idx, offset);
                        }
                     });
                  }
               });
            }
         },
         t if (TAG_HIST_SELECT_BASE..TAG_HIST_SELECT_BASE + 20).contains(&t) => {
            if matches!(event, UiEvent::Press) {
               let idx = (t - TAG_HIST_SELECT_BASE) as usize;
               let offset = local_offset_sec(host::now());
               let open_single = DIALOG.with_borrow_mut(|dlg| {
                  if let ActiveDialog::History { view, selected } = dlg {
                     if view.split {
                        *selected = idx;
                        HISTORY.with_borrow(|items| {
                           select_history_item(view, items, idx, offset);
                        });
                        return None;
                     }
                     return HISTORY.with_borrow(|list| list.get(idx).cloned());
                  }
                  None
               });
               if let Some(it) = open_single {
                  show_result(it, true);
               }
            }
         },
         t if (TAG_HIST_DEL_BASE..TAG_HIST_DEL_BASE + 20).contains(&t) => {
            if matches!(event, UiEvent::Press) {
               let idx = (t - TAG_HIST_DEL_BASE) as usize;
               let next_sel = DIALOG.with_borrow(|dlg| match dlg {
                  ActiveDialog::History { selected, .. } => {
                     if *selected > idx {
                        *selected - 1
                     } else {
                        *selected
                     }
                  },
                  _ => 0,
               });
               HISTORY.with_borrow_mut(|list| {
                  if idx < list.len() {
                     list.remove(idx);
                     save_history(list);
                  }
               });
               show_history(next_sel).await;
            }
         },
         TAG_HIST_FOOTER_WEBHOOK => {
            if matches!(event, UiEvent::Press) {
               let item = DIALOG.with_borrow(|dlg| match dlg {
                  ActiveDialog::History { selected, .. } => {
                     HISTORY.with_borrow(|list| list.get(*selected).cloned())
                  },
                  _ => None,
               });
               if let Some(it) = item {
                  send_result_to_webhook(&it).await;
               }
            }
         },
         TAG_HIST_FOOTER_COPY => {
            if matches!(event, UiEvent::Press) {
               let sel = DIALOG.with_borrow(|dlg| match dlg {
                  ActiveDialog::History { selected, .. } => Some(*selected),
                  _ => None,
               });
               if let Some(idx) = sel {
                  HISTORY.with_borrow(|list| {
                     if let Some(item) = list.get(idx) {
                        copy(&format_copy_text(item));
                        toast("Copied summary.");
                     }
                  });
               }
            }
         },
         TAG_HIST_FOOTER_BACK => {
            if matches!(event, UiEvent::Press) {
               if let Some(ch) = DASH_STATE
                  .with_borrow(|st| st.as_ref().map(|s| s.channel_id))
                  .or_else(|| current_place().channel)
               {
                  open_dashboard_for_channel(ch).await;
               } else {
                  DIALOG.set(ActiveDialog::None);
               }
            }
         },
         TAG_HIST_FOOTER_CLEAR => {
            if matches!(event, UiEvent::Press) {
               HISTORY.with_borrow_mut(|list| {
                  list.clear();
                  save_history(list);
               });
               toast("Cleared history.");
               show_history(0).await;
            }
         },
         t if (TAG_AUTO_SELECT_BASE..TAG_AUTO_SELECT_BASE + 20).contains(&t) => {
            if matches!(event, UiEvent::Press) {
               let idx = (t - TAG_AUTO_SELECT_BASE) as usize;
               DIALOG.with_borrow_mut(|dlg| {
                  if let ActiveDialog::Auto { view, state } = dlg
                     && idx < state.entries.len()
                  {
                     state.selected = idx;
                     if let Some(entry) = state.entries.get_mut(idx) {
                        entry.buffered_count = AUTO_BUFFERS
                           .with_borrow(|b| b.get(&entry.rule.channel_id).map_or(0, Vec::len));
                     }
                     refresh_auto_view(view, state);
                  }
               });
            }
         },
         t if (TAG_AUTO_DEL_BASE..TAG_AUTO_DEL_BASE + 20).contains(&t) => {
            if matches!(event, UiEvent::Press) {
               let idx = (t - TAG_AUTO_DEL_BASE) as usize;
               let removed_ch = DIALOG.with_borrow_mut(|dlg| {
                  if let ActiveDialog::Auto { state, .. } = dlg
                     && let Some(entry) = state.entries.get_mut(idx)
                  {
                     entry.rule.enabled = false;
                     let _ = upsert_auto_rule(&entry.rule);
                     return Some(entry.rule.channel_id);
                  }
                  None
               });
               if removed_ch.is_some() {
                  open_auto_manager(None).await;
               }
            }
         },
         TAG_AUTO_ENABLE_TOGGLE => {
            if let UiEvent::Toggled(on) = event {
               let err_msg = DIALOG.with_borrow_mut(|dlg| {
                  if let ActiveDialog::Auto { view, state } = dlg
                     && let Some(entry) = state.current_mut()
                  {
                     entry.rule.enabled = on;
                     if on {
                        entry.rule.last_run_at = host::now();
                     }
                     match upsert_auto_rule(&entry.rule) {
                        Ok(()) => {
                           refresh_auto_view(view, state);
                           None
                        },
                        Err(err) => {
                           entry.rule.enabled = false;
                           Some(err)
                        },
                     }
                  } else {
                     None
                  }
               });
               if let Some(err) = err_msg {
                  toast(&err);
               }
            }
         },
         TAG_AUTO_TRIGGER_SEG => {
            if let UiEvent::Input(val) = event
               && let Some(kind) = AutoTriggerKind::parse(&val)
            {
               DIALOG.with_borrow_mut(|dlg| {
                  if let ActiveDialog::Auto { view, state } = dlg
                     && let Some(entry) = state.current_mut()
                  {
                     entry.rule.trigger_kind = kind;
                     let _ = upsert_auto_rule(&entry.rule);
                     refresh_auto_view(view, state);
                  }
               });
            }
         },
         TAG_AUTO_VALUE_SLIDER => {
            if let UiEvent::Input(val) = event
               && let Ok(num) = val.parse::<f32>()
            {
               DIALOG.with_borrow_mut(|dlg| {
                  if let ActiveDialog::Auto { view, state } = dlg
                     && let Some(entry) = state.current_mut()
                  {
                     match entry.rule.trigger_kind {
                        AutoTriggerKind::Interval => {
                           let hours = (num.round() as u64).clamp(1, 24);
                           entry.rule.interval_minutes = hours * 60;
                        },
                        AutoTriggerKind::Messages => {
                           let snapped = ((num / 50.0).round() as usize) * 50;
                           entry.rule.message_threshold = snapped.clamp(100, 500);
                        },
                     }
                     let _ = upsert_auto_rule(&entry.rule);
                     update_auto_caption(view, state);
                  }
               });
            }
         },
         TAG_AUTO_WEBHOOK_SEG => {
            if let UiEvent::Input(val) = event {
               DIALOG.with_borrow_mut(|dlg| {
                  if let ActiveDialog::Auto { state, .. } = dlg
                     && let Some(entry) = state.current_mut()
                  {
                     entry.rule.webhook_tab = if val == "off" {
                        None
                     } else {
                        SummaryFormat::parse(&val)
                     };
                     let _ = upsert_auto_rule(&entry.rule);
                  }
               });
            }
         },
         TAG_AUTO_RUN_NOW => {
            if matches!(event, UiEvent::Press) {
               let ch = DIALOG.with_borrow(|dlg| match dlg {
                  ActiveDialog::Auto { state, .. } => state.current().map(|e| e.rule.channel_id),
                  _ => None,
               });
               if let Some(ch_id) = ch {
                  DIALOG.set(ActiveDialog::None);
                  toast("Summarizing buffered messages…");
                  run_auto_summary(ch_id).await;
               }
            }
         },
         TAG_AUTO_FOOTER_BACK => {
            if matches!(event, UiEvent::Press) {
               let ch = DIALOG.with_borrow(|dlg| match dlg {
                  ActiveDialog::Auto { state, .. } => state.current().map(|e| e.rule.channel_id),
                  _ => None,
               })
               .or_else(|| current_place().channel);
               if let Some(ch) = ch {
                  open_dashboard_for_channel(ch).await;
               }
            }
         },
         TAG_AUTO_FOOTER_DONE => {
            if matches!(event, UiEvent::Press) {
               DIALOG.set(ActiveDialog::None);
            }
         },
         _ => {},
      }
   }
}
