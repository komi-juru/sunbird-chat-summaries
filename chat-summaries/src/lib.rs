mod api;
mod core;
mod ui;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use exports::sunbird::plugin::ui_handler::Event as UiEvent;
use sunbird::plugin::{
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
use sunbird_sdk::Slot;

use crate::api::{
   CollectParams,
   PluginSettings,
   TaggedLogContext,
   collect_channel_messages,
   generate_all_tabs_with_auto_chunking,
   get_channel_checkpoint,
   get_discord_locale,
   load_channel_metadata,
   read_channel_unread_state,
   save_channel_checkpoint,
   send_to_webhook,
   test_gemini_connection,
};
use crate::core::{
   CollectMode,
   DEFAULT_GEMINI_MODEL,
   MESSAGE_COUNTS,
   SummaryFormat,
   TIME_RANGES,
   build_chat_log,
   format_clock,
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
   DashboardState,
   DashboardView,
   HistoryView,
   ResultView,
   SummaryResult,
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
   TAG_MENU_CHANNEL,
   TAG_RES_FOOTER_COPY,
   TAG_RES_FOOTER_HISTORY,
   TAG_RES_FOOTER_WEBHOOK,
   TAG_RES_TABS,
   open_dashboard,
   open_history_dialog,
   open_result_dialog,
   refresh_dashboard_scope,
   replace_result_body,
   select_history_item,
   set_dashboard_busy,
   update_dashboard_caption,
   update_dashboard_progress,
};

const PREFS_STORAGE_KEY: &str = "dashboardOptions";
const HISTORY_STORAGE_KEY: &str = "summaryHistory";
const HISTORY_LIMIT: usize = 20;

struct HeaderButton {
   node:     Node,
   _mounted: Mounted,
}

#[derive(Default)]
struct Registrations {
   header_btn:   Option<HeaderButton>,
   channel_menu: Option<Action>,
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
   static NEXT_ROOT_SEQ: Cell<u32> = const { Cell::new(0) };
   static BUSY: Cell<bool> = const { Cell::new(false) };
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

      out.push(SummaryResult {
         id,
         channel_id,
         channel_title,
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
         "{{\"id\":\"{}\",\"channelId\":\"{}\",\"channelTitle\":{},\"format\":{},\"summary\":{},\"variants\":{{{}}},\"messageCount\":{},\"firstTs\":{},\"lastTs\":{},\"createdAt\":{},\"names\":{{{}}}}}",
         item.id,
         item.channel_id,
         json_escape(&item.channel_title),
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

fn show_history(selected: usize) {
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

async fn send_result_to_webhook(result: &SummaryResult) {
   if WEBHOOK_BUSY.replace(true) {
      return;
   }
   let url = PluginSettings::load().webhook_url;
   let title = format!("{} · {}", result.channel_title, result.format.label());
   toast("Sending to webhook…");
   let outcome = send_to_webhook(
      &url,
      &title,
      &result.summary,
      result.message_count,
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
         key:         "customPrompt".to_owned(),
         title:       "Custom Prompt".to_owned(),
         description: Some("Optional extra instructions applied to summaries.".to_owned()),
         kind:        SettingKind::Text(String::new()),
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
   if let Some(last_msg) = messages.last() {
      save_channel_checkpoint(channel_id, last_msg.id, host::now());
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

   let finished_at = host::now();
   let result = SummaryResult {
      id: finished_at,
      channel_id,
      channel_title,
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
   version: "1.0.0",
   author: "komi-juru",
   min_sunbird: "2026.12.19.2012",
)]
impl Plugin for ChatSummaries {
   async fn init() -> Result<(), String> {
      define_plugin_settings();
      HISTORY.set(load_history());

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

      REGS.set(regs);
      Ok(())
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
         _ => {},
      }
   }

   async fn menu_action(tag: u32, _child: Option<u32>, target: MenuTarget, id: u64) {
      if tag == TAG_MENU_CHANNEL && target == MenuTarget::Channel {
         open_dashboard_for_channel(id).await;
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
         TAG_DASH_FOOTER_HISTORY => {
            if matches!(event, UiEvent::Press) {
               show_history(0);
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
               show_history(0);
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
               show_history(next_sel);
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
               show_history(0);
            }
         },
         _ => {},
      }
   }
}
