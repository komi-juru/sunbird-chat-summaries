use crate::core::{
   AutoRule,
   AutoTriggerKind,
   CollectMode,
   MESSAGE_COUNTS,
   MIN_AUTO_MESSAGES,
   SummaryFormat,
   TIME_RANGES,
   format_clock,
   format_interval_label,
   format_short_datetime,
   is_segment_header,
   mentions_to_names,
   parse_topic,
};
use crate::sunbird::plugin::{
   types::Icon,
   ui::{
      Align,
      Button,
      ButtonStyle,
      Component,
      Dialog,
      DialogSize,
      Mounted,
      Node,
      Progress,
      Scroll,
      Select,
      SelectEntry,
      Slider,
      SliderMark,
      Space,
      Stack,
      Text,
      TextStyle,
      Toggle,
      open_dialog,
   },
};

// Top-level action tags
pub const TAG_HEADER_BTN: u32 = 1;
pub const TAG_MENU_CHANNEL: u32 = 2;
pub const TAG_MENU_AUTO: u32 = 3;

// Summarize dialog tags
pub const TAG_DASH_ROOT: u32 = 100;
pub const TAG_DASH_MODE_SEG: u32 = 101;
pub const TAG_DASH_MODE_BTN_BASE: u32 = 102; // 102..=105 (mobile fallback)
pub const TAG_DASH_VALUE_SLIDER: u32 = 106;
pub const TAG_DASH_VALUE_BTN_BASE: u32 = 107; // 107..=111 (mobile fallback)
pub const TAG_DASH_FOOTER_AUTO: u32 = 118;
pub const TAG_DASH_FOOTER_HISTORY: u32 = 119;
pub const TAG_DASH_FOOTER_CANCEL: u32 = 120;
pub const TAG_DASH_FOOTER_RUN: u32 = 121;

// Result dialog tags
pub const TAG_RES_ROOT: u32 = 200;
pub const TAG_RES_TABS: u32 = 201;
pub const TAG_RES_FOOTER_HISTORY: u32 = 202;
pub const TAG_RES_FOOTER_WEBHOOK: u32 = 203;
pub const TAG_RES_FOOTER_COPY: u32 = 204;

// History dialog tags
pub const TAG_HIST_ROOT: u32 = 300;
pub const TAG_HIST_VARIANT_TABS: u32 = 301;
pub const TAG_HIST_SELECT_BASE: u32 = 310; // 310..=329
pub const TAG_HIST_DEL_BASE: u32 = 340; // 340..=359
pub const TAG_HIST_FOOTER_CLEAR: u32 = 390;
pub const TAG_HIST_FOOTER_BACK: u32 = 391;
pub const TAG_HIST_FOOTER_WEBHOOK: u32 = 392;
pub const TAG_HIST_FOOTER_COPY: u32 = 393;

// Auto-Summarize dialog tags
pub const TAG_AUTO_ROOT: u32 = 400;
pub const TAG_AUTO_ENABLE_TOGGLE: u32 = 401;
pub const TAG_AUTO_TRIGGER_SEG: u32 = 402;
pub const TAG_AUTO_VALUE_SLIDER: u32 = 403;
pub const TAG_AUTO_WEBHOOK_SEG: u32 = 404;
pub const TAG_AUTO_RUN_NOW: u32 = 405;
pub const TAG_AUTO_SELECT_BASE: u32 = 420; // 420..=439
pub const TAG_AUTO_DEL_BASE: u32 = 450; // 450..=469
pub const TAG_AUTO_FOOTER_BACK: u32 = 490;
pub const TAG_AUTO_FOOTER_DONE: u32 = 491;

#[derive(Clone, Debug)]
pub struct DashboardState {
   pub channel_id:        u64,
   pub subtitle:          String,
   pub has_unread:        bool,
   pub unread_mentions:   u64,
   pub last_summary_time: Option<String>,
   pub has_history:       bool,
   pub mode:              CollectMode,
   pub message_count:     usize,
   pub time_hours:        u64,
   pub busy:              bool,
   pub progress_value:    f32,
   pub status_text:       String,
}

#[derive(Clone, Debug)]
pub struct SummaryResult {
   pub id:            u64,
   pub channel_id:    u64,
   pub channel_title: String,
   pub guild_name:    String,
   pub format:        SummaryFormat,
   pub summary:       String,
   pub variants:      Vec<(SummaryFormat, String)>,
   pub message_count: usize,
   pub first_ts:      u64,
   pub last_ts:       u64,
   pub created_at:    u64,
   pub names:         Vec<(u64, String)>,
}

impl SummaryResult {
   pub fn name_of(&self, id: u64) -> String {
      self
         .names
         .iter()
         .find(|(uid, _)| *uid == id)
         .map(|(_, name)| name.clone())
         .unwrap_or_else(|| id.to_string())
   }

   pub fn select_variant(&mut self, fmt: SummaryFormat) -> bool {
      if let Some((_, text)) = self.variants.iter().find(|(f, _)| *f == fmt) {
         self.format = fmt;
         self.summary = text.clone();
         return true;
      }
      false
   }
}

pub struct DashboardView {
   pub _dialog:        Mounted,
   pub root_tag:       u32,
   pub controls_slot:  Node,
   pub controls_inner: Option<Node>,
   pub value_slot:     Option<Node>,
   pub value_inner:    Option<Node>,
   pub value_caption:  Option<Node>,
   pub progress_slot:  Node,
   pub progress_inner: Option<Node>,
   pub progress_bar:   Option<Node>,
   pub progress_label: Option<Node>,
   pub footer:         Node,
   pub footer_buttons: Vec<Node>,
}

pub struct ResultView {
   pub _dialog:   Mounted,
   pub root_tag:  u32,
   pub tabs:      Option<Node>,
   pub body_slot: Node,
   pub body_node: Option<Node>,
}

pub struct HistoryView {
   pub _dialog:     Mounted,
   pub root_tag:    u32,
   pub split:       bool,
   pub row_buttons: Vec<(usize, Node)>,
   pub detail_slot: Option<Node>,
   pub detail_node: Option<Node>,
}

#[derive(Clone, Debug)]
pub struct AutoChannelEntry {
   pub rule:           AutoRule,
   pub buffered_count: usize,
}

#[derive(Clone, Debug)]
pub struct AutoState {
   pub entries:     Vec<AutoChannelEntry>,
   pub selected:    usize,
   pub has_webhook: bool,
}

impl AutoState {
   pub fn current(&self) -> Option<&AutoChannelEntry> {
      self.entries.get(self.selected)
   }

   pub fn current_mut(&mut self) -> Option<&mut AutoChannelEntry> {
      self.entries.get_mut(self.selected)
   }
}

pub struct AutoView {
   pub _dialog:       Mounted,
   pub root_tag:      u32,
   pub split:         bool,
   pub row_buttons:   Vec<(usize, Node)>,
   pub detail_slot:   Node,
   pub detail_inner:  Option<Node>,
   pub value_caption: Option<Node>,
}

fn col(gap: Space) -> Component {
   Component::Column(Stack {
      gap,
      align: Align::Stretch,
      wrap: false,
   })
}

fn row(gap: Space, wrap: bool) -> Component {
   Component::Row(Stack {
      gap,
      align: Align::Center,
      wrap,
   })
}

fn text_node(tag: u32, value: &str, style: TextStyle) -> Option<Node> {
   Node::create(
      tag,
      &Component::Text(Text {
         value: value.to_owned(),
         style,
         color: None,
      }),
   )
   .ok()
}

fn button_node(
   tag: u32,
   label: &str,
   icon: Option<&str>,
   style: ButtonStyle,
   active: bool,
   disabled: bool,
) -> Option<Node> {
   Node::create(
      tag,
      &Component::Button(Button {
         label: label.to_owned(),
         icon: icon.map(|n| Icon::Mana(n.to_owned())),
         style,
         active,
         disabled,
      }),
   )
   .ok()
}

fn scope_caption_text(state: &DashboardState) -> Option<String> {
   match state.mode {
      CollectMode::Count => Some(format!("Latest {} messages", state.message_count)),
      CollectMode::Time => {
         let unit = if state.time_hours == 1 { "hour" } else { "hours" };
         Some(format!("Last {} {unit}", state.time_hours))
      },
      CollectMode::Unread | CollectMode::SinceLast => None,
   }
}

fn build_scope_control(state: &DashboardState) -> Option<(Node, Option<Node>)> {
   let wrap = Node::create(TAG_DASH_ROOT, &col(Space::Xs)).ok()?;
   let mut caption_node = None;

   match state.mode {
      CollectMode::Count => {
         if let Some(text) = scope_caption_text(state)
            && let Some(caption) = text_node(TAG_DASH_ROOT, &text, TextStyle::Muted)
         {
            wrap.insert(&caption, None);
            caption_node = Some(caption);
         }

         let marks = vec![
            SliderMark { value: 100.0, label: Some("100".to_owned()) },
            SliderMark { value: 500.0, label: Some("500".to_owned()) },
            SliderMark { value: 1000.0, label: Some("1k".to_owned()) },
            SliderMark { value: 1500.0, label: Some("1.5k".to_owned()) },
            SliderMark { value: 2000.0, label: Some("2k".to_owned()) },
         ];

         if let Ok(slider) = Node::create_slider(
            TAG_DASH_VALUE_SLIDER,
            &Slider {
               min: 100.0,
               max: 2000.0,
               step: 50.0,
               value: (state.message_count.clamp(100, 2000)) as f32,
               marks,
            },
         ) {
            wrap.insert(&slider, None);
         } else {
            let btns = Node::create(TAG_DASH_ROOT, &row(Space::Xs, true)).ok()?;
            for (i, &c) in MESSAGE_COUNTS.iter().enumerate() {
               let active = c == state.message_count;
               if let Some(b) = button_node(
                  TAG_DASH_VALUE_BTN_BASE + i as u32,
                  &c.to_string(),
                  None,
                  if active { ButtonStyle::Primary } else { ButtonStyle::Pill },
                  active,
                  state.busy,
               ) {
                  btns.insert(&b, None);
               }
            }
            wrap.insert(&btns, None);
         }
      },
      CollectMode::Time => {
         if let Some(text) = scope_caption_text(state)
            && let Some(caption) = text_node(TAG_DASH_ROOT, &text, TextStyle::Muted)
         {
            wrap.insert(&caption, None);
            caption_node = Some(caption);
         }

         let marks = vec![
            SliderMark { value: 1.0, label: Some("1h".to_owned()) },
            SliderMark { value: 6.0, label: Some("6h".to_owned()) },
            SliderMark { value: 12.0, label: Some("12h".to_owned()) },
            SliderMark { value: 18.0, label: Some("18h".to_owned()) },
            SliderMark { value: 24.0, label: Some("24h".to_owned()) },
         ];

         if let Ok(slider) = Node::create_slider(
            TAG_DASH_VALUE_SLIDER,
            &Slider {
               min: 1.0,
               max: 24.0,
               step: 1.0,
               value: (state.time_hours.clamp(1, 24)) as f32,
               marks,
            },
         ) {
            wrap.insert(&slider, None);
         } else {
            let btns = Node::create(TAG_DASH_ROOT, &row(Space::Xs, true)).ok()?;
            for (i, &h) in TIME_RANGES.iter().enumerate() {
               let active = h == state.time_hours;
               if let Some(b) = button_node(
                  TAG_DASH_VALUE_BTN_BASE + i as u32,
                  &format!("{h}h"),
                  None,
                  if active { ButtonStyle::Primary } else { ButtonStyle::Pill },
                  active,
                  state.busy,
               ) {
                  btns.insert(&b, None);
               }
            }
            wrap.insert(&btns, None);
         }
      },
      CollectMode::Unread => {
         let copy = if state.has_unread && state.unread_mentions > 0 {
            format!(
               "Summarizes unread messages since your last read marker ({} mentions).",
               state.unread_mentions
            )
         } else if state.has_unread {
            "Summarizes unread messages since your last read marker.".to_owned()
         } else {
            "You're caught up. Will check for new messages since your last read marker.".to_owned()
         };
         if let Some(t) = text_node(TAG_DASH_ROOT, &copy, TextStyle::Muted) {
            wrap.insert(&t, None);
         }
      },
      CollectMode::SinceLast => {
         let copy = match &state.last_summary_time {
            Some(t) => format!("Summarizes new messages since your last summary at {t}."),
            None => "No previous summary for this channel yet — will summarize recent messages.".to_owned(),
         };
         if let Some(t) = text_node(TAG_DASH_ROOT, &copy, TextStyle::Muted) {
            wrap.insert(&t, None);
         }
      },
   }

   Some((wrap, caption_node))
}

fn populate_dashboard_footer(footer: &Node, old: &mut Vec<Node>, busy: bool, has_history: bool) {
   for node in old.drain(..) {
      footer.remove(&node);
   }
   if busy {
      if let Some(b) = button_node(TAG_DASH_FOOTER_CANCEL, "Cancel", None, ButtonStyle::Danger, false, false) {
         footer.insert(&b, None);
         old.push(b);
      }
      return;
   }
   if let Some(b) = button_node(TAG_DASH_FOOTER_AUTO, "Auto", None, ButtonStyle::Ghost, false, false) {
      footer.insert(&b, None);
      old.push(b);
   }
   if has_history
      && let Some(b) = button_node(
         TAG_DASH_FOOTER_HISTORY,
         "History",
         None,
         ButtonStyle::Ghost,
         false,
         false,
      )
   {
      footer.insert(&b, None);
      old.push(b);
   }
   if let Some(b) = button_node(TAG_DASH_FOOTER_RUN, "Summarize", None, ButtonStyle::Primary, false, false) {
      footer.insert(&b, None);
      old.push(b);
   }
}

struct ControlsParts {
   inner:         Node,
   value_slot:    Node,
   value_inner:   Option<Node>,
   value_caption: Option<Node>,
}

fn build_dashboard_controls(state: &DashboardState) -> Result<ControlsParts, String> {
   let wrap = Node::create(TAG_DASH_ROOT, &col(Space::Md)).map_err(|e| format!("{e:?}"))?;

   let mode_entries: Vec<SelectEntry> = CollectMode::ALL
      .iter()
      .map(|m| SelectEntry {
         value: m.as_str().to_owned(),
         label: m.label().to_owned(),
      })
      .collect();

   if let Ok(seg) = Node::create_segmented(
      TAG_DASH_MODE_SEG,
      &Select {
         entries:  mode_entries,
         selected: Some(state.mode.as_str().to_owned()),
      },
   ) {
      wrap.insert(&seg, None);
   } else if let Ok(btn_row) = Node::create(TAG_DASH_ROOT, &row(Space::Xs, true)) {
      for (i, m) in CollectMode::ALL.iter().enumerate() {
         if let Some(b) = button_node(
            TAG_DASH_MODE_BTN_BASE + i as u32,
            m.label(),
            None,
            if *m == state.mode { ButtonStyle::Primary } else { ButtonStyle::Pill },
            *m == state.mode,
            false,
         ) {
            btn_row.insert(&b, None);
         }
      }
      wrap.insert(&btn_row, None);
   }

   let value_slot = Node::create(TAG_DASH_ROOT, &col(Space::Xs)).map_err(|e| format!("{e:?}"))?;
   let (value_inner, value_caption) = match build_scope_control(state) {
      Some((inner, cap)) => {
         value_slot.insert(&inner, None);
         (Some(inner), cap)
      },
      None => (None, None),
   };
   wrap.insert(&value_slot, None);

   Ok(ControlsParts {
      inner: wrap,
      value_slot,
      value_inner,
      value_caption,
   })
}

pub fn open_dashboard(root_tag: u32, state: &DashboardState) -> Result<DashboardView, String> {
   let root = Node::create(root_tag, &col(Space::Md)).map_err(|e| format!("{e:?}"))?;

   let controls_slot = Node::create(TAG_DASH_ROOT, &col(Space::None)).map_err(|e| format!("{e:?}"))?;
   let (controls_inner, value_slot, value_inner, value_caption) = if !state.busy {
      let parts = build_dashboard_controls(state)?;
      controls_slot.insert(&parts.inner, None);
      (
         Some(parts.inner),
         Some(parts.value_slot),
         parts.value_inner,
         parts.value_caption,
      )
   } else {
      (None, None, None, None)
   };
   root.insert(&controls_slot, None);

   let progress_slot = Node::create(TAG_DASH_ROOT, &col(Space::Xs)).map_err(|e| format!("{e:?}"))?;
   root.insert(&progress_slot, None);

   let footer = Node::create(TAG_DASH_ROOT, &row(Space::Sm, false)).map_err(|e| format!("{e:?}"))?;
   let mut footer_buttons = Vec::new();
   populate_dashboard_footer(&footer, &mut footer_buttons, state.busy, state.has_history);

   let dialog = open_dialog(
      &Dialog {
         title:    "Summarize".to_owned(),
         subtitle: Some(state.subtitle.clone()),
         size:     DialogSize::Medium,
      },
      &root,
      Some(&footer),
   )
   .map_err(|e| format!("{e:?}"))?;

   let mut view = DashboardView {
      _dialog: dialog,
      root_tag,
      controls_slot,
      controls_inner,
      value_slot,
      value_inner,
      value_caption,
      progress_slot,
      progress_inner: None,
      progress_bar: None,
      progress_label: None,
      footer,
      footer_buttons,
   };
   if state.busy {
      update_dashboard_progress(&mut view, state.progress_value, &state.status_text);
   }
   Ok(view)
}

pub fn set_dashboard_busy(view: &mut DashboardView, state: &DashboardState) {
   if state.busy {
      if let Some(old) = view.controls_inner.take() {
         view.controls_slot.remove(&old);
      }
      view.value_slot = None;
      view.value_inner = None;
      view.value_caption = None;
   } else {
      clear_dashboard_progress(view);
      if view.controls_inner.is_none()
         && let Ok(parts) = build_dashboard_controls(state)
      {
         view.controls_slot.insert(&parts.inner, None);
         view.controls_inner = Some(parts.inner);
         view.value_slot = Some(parts.value_slot);
         view.value_inner = parts.value_inner;
         view.value_caption = parts.value_caption;
      }
   }
   populate_dashboard_footer(&view.footer, &mut view.footer_buttons, state.busy, state.has_history);
}

pub fn refresh_dashboard_scope(view: &mut DashboardView, state: &DashboardState) {
   let Some(slot) = &view.value_slot else {
      return;
   };
   if let Some(old) = view.value_inner.take() {
      slot.remove(&old);
   }
   view.value_caption = None;
   if let Some((next, cap)) = build_scope_control(state) {
      slot.insert(&next, None);
      view.value_inner = Some(next);
      view.value_caption = cap;
   }
}

pub fn update_dashboard_caption(view: &DashboardView, state: &DashboardState) {
   if let (Some(caption), Some(text)) = (&view.value_caption, scope_caption_text(state)) {
      let _ = caption.update(&Component::Text(Text {
         value: text,
         style: TextStyle::Muted,
         color: None,
      }));
   }
}

pub fn update_dashboard_progress(view: &mut DashboardView, value: f32, status: &str) {
   let clamped = value.clamp(0.0, 1.0);
   if let (Some(bar), Some(lbl)) = (&view.progress_bar, &view.progress_label) {
      let _ = bar.update_progress(&Progress {
         value: clamped,
         label: status.to_owned(),
      });
      let _ = lbl.update(&Component::Text(Text {
         value: status.to_owned(),
         style: TextStyle::Muted,
         color: None,
      }));
      return;
   }

   if let Some(old) = view.progress_inner.take() {
      view.progress_slot.remove(&old);
   }
   if let Ok(wrap) = Node::create(TAG_DASH_ROOT, &col(Space::Sm)) {
      let bar = Node::create_progress(
         TAG_DASH_ROOT,
         &Progress {
            value: clamped,
            label: status.to_owned(),
         },
      )
      .ok();
      if let Some(b) = &bar {
         wrap.insert(b, None);
      }
      let lbl = text_node(TAG_DASH_ROOT, status, TextStyle::Muted);
      if let Some(l) = &lbl {
         wrap.insert(l, None);
      }
      view.progress_slot.insert(&wrap, None);
      view.progress_inner = Some(wrap);
      view.progress_bar = bar;
      view.progress_label = lbl;
   }
}

pub fn clear_dashboard_progress(view: &mut DashboardView) {
   if let Some(old) = view.progress_inner.take() {
      view.progress_slot.remove(&old);
   }
   view.progress_bar = None;
   view.progress_label = None;
}

/// Shared native Discord summary body builder (headings + jump links + clickable mentions).
fn build_summary_content(tag: u32, result: &SummaryResult) -> Option<Node> {
   let content = Node::create(tag, &col(Space::Sm)).ok()?;
   let mut current_section: Option<Node> = None;
   let mut has_any_block = false;

   let flush_section = |section: &mut Option<Node>, parent: &Node| {
      if let Some(sec) = section.take() {
         parent.insert(&sec, None);
      }
   };

   for raw_line in result.summary.lines() {
      let trimmed = raw_line.trim();
      if trimmed.is_empty() {
         continue;
      }

      if is_segment_header(trimmed) {
         flush_section(&mut current_section, &content);
         if has_any_block
            && let Ok(div) = Node::create(tag, &Component::Divider)
         {
            content.insert(&div, None);
         }
         let clean_header = trimmed.trim_start_matches('🕒').trim();
         if let Some(h) = text_node(tag, clean_header, TextStyle::Label) {
            content.insert(&h, None);
         }
         has_any_block = true;
      } else if let Some((topic, _jump_url)) = parse_topic(trimmed) {
         flush_section(&mut current_section, &content);
         if has_any_block
            && let Ok(div) = Node::create(tag, &Component::Divider)
         {
            content.insert(&div, None);
         }
         let section = Node::create(tag, &col(Space::Xs)).ok()?;
         let safe_topic = mentions_to_names(&topic, |id| result.name_of(id));
         if let Some(h) = text_node(tag, &safe_topic, TextStyle::Heading) {
            section.insert(&h, None);
         }
         current_section = Some(section);
         has_any_block = true;
      } else {
         let rendered = if let Some(bullet) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
         {
            format!("• {bullet}")
         } else {
            trimmed.to_owned()
         };

         let line_node = Node::create_markup(tag, &rendered).ok().or_else(|| {
            let fallback = mentions_to_names(&rendered, |id| result.name_of(id));
            text_node(tag, &fallback, TextStyle::Body)
         });

         if let Some(node) = line_node {
            if let Some(sec) = &current_section {
               sec.insert(&node, None);
            } else {
               content.insert(&node, None);
            }
            has_any_block = true;
         }
      }
   }
   flush_section(&mut current_section, &content);
   Some(content)
}

fn build_scrollable_result_body(result: &SummaryResult) -> Option<Node> {
   let scroll = Node::create(
      TAG_RES_ROOT,
      &Component::Scroll(Scroll {
         max_height: Some(460),
         columns:    1,
      }),
   )
   .ok()?;
   if let Some(content) = build_summary_content(TAG_RES_ROOT, result) {
      scroll.insert(&content, None);
   }
   Some(scroll)
}

fn variants_select(result: &SummaryResult) -> Select {
   Select {
      entries:  result
         .variants
         .iter()
         .map(|(f, _)| SelectEntry {
            value: f.as_str().to_owned(),
            label: f.label().to_owned(),
         })
         .collect(),
      selected: Some(result.format.as_str().to_owned()),
   }
}

pub fn open_result_dialog(
   root_tag: u32,
   result: &SummaryResult,
   offset_sec: i32,
   from_history: bool,
   has_webhook: bool,
) -> Result<ResultView, String> {
   let root = Node::create(root_tag, &col(Space::Sm)).map_err(|e| format!("{e:?}"))?;

   let tabs = if result.variants.len() > 1 {
      let select = variants_select(result);
      let node = Node::create_tabs(TAG_RES_TABS, &select)
         .or_else(|_| Node::create_segmented(TAG_RES_TABS, &select))
         .ok();
      if let Some(t) = &node {
         root.insert(t, None);
      }
      node
   } else {
      None
   };

   let body_slot = Node::create(TAG_RES_ROOT, &col(Space::Xs)).map_err(|e| format!("{e:?}"))?;
   let body_node = build_scrollable_result_body(result);
   if let Some(b) = &body_node {
      body_slot.insert(b, None);
   }
   root.insert(&body_slot, None);

   let footer = Node::create(TAG_RES_ROOT, &row(Space::Sm, false)).map_err(|e| format!("{e:?}"))?;
   let nav_label = if from_history { "Back" } else { "History" };
   if let Some(b) = button_node(TAG_RES_FOOTER_HISTORY, nav_label, None, ButtonStyle::Ghost, false, false) {
      footer.insert(&b, None);
   }
   if has_webhook
      && let Some(b) = button_node(
         TAG_RES_FOOTER_WEBHOOK,
         "Send to Webhook",
         None,
         ButtonStyle::Secondary,
         false,
         false,
      )
   {
      footer.insert(&b, None);
   }
   if let Some(b) = button_node(TAG_RES_FOOTER_COPY, "Copy", None, ButtonStyle::Primary, false, false) {
      footer.insert(&b, None);
   }

   let subtitle = if result.first_ts > 0 && result.last_ts > 0 {
      format!(
         "{} messages · {}–{}",
         result.message_count,
         format_clock(result.first_ts, offset_sec),
         format_clock(result.last_ts, offset_sec)
      )
   } else {
      format!("{} messages", result.message_count)
   };

   let dialog = open_dialog(
      &Dialog {
         title:    result.channel_title.clone(),
         subtitle: Some(subtitle),
         size:     DialogSize::Large,
      },
      &root,
      Some(&footer),
   )
   .map_err(|e| format!("{e:?}"))?;

   Ok(ResultView {
      _dialog: dialog,
      root_tag,
      tabs,
      body_slot,
      body_node,
   })
}

pub fn replace_result_body(view: &mut ResultView, result: &SummaryResult) {
   if let Some(tabs) = &view.tabs {
      let sel = variants_select(result);
      let _ = tabs.update_tabs(&sel).or_else(|_| tabs.update_segmented(&sel));
   }
   if let Some(old) = view.body_node.take() {
      view.body_slot.remove(&old);
   }
   if let Some(next) = build_scrollable_result_body(result) {
      view.body_slot.insert(&next, None);
      view.body_node = Some(next);
   }
}

fn build_history_detail(item: &SummaryResult, offset_sec: i32) -> Option<Node> {
   let wrap = Node::create(TAG_HIST_ROOT, &col(Space::Sm)).ok()?;
   let header = Node::create(TAG_HIST_ROOT, &col(Space::None)).ok()?;
   if let Some(h) = text_node(TAG_HIST_ROOT, &item.channel_title, TextStyle::Heading) {
      header.insert(&h, None);
   }
   let prefix = if !item.guild_name.is_empty() && item.guild_name != "Direct Messages" {
      format!("{} · ", item.guild_name)
   } else {
      String::new()
   };
   let meta = if item.first_ts > 0 && item.last_ts > 0 {
      format!(
         "{prefix}{} messages · {}–{} · {}",
         item.message_count,
         format_clock(item.first_ts, offset_sec),
         format_clock(item.last_ts, offset_sec),
         format_short_datetime(item.created_at, offset_sec)
      )
   } else {
      format!(
         "{prefix}{} messages · {}",
         item.message_count,
         format_short_datetime(item.created_at, offset_sec)
      )
   };
   if let Some(m) = text_node(TAG_HIST_ROOT, &meta, TextStyle::Muted) {
      header.insert(&m, None);
   }
   wrap.insert(&header, None);

   if item.variants.len() > 1 {
      let select = Select {
         entries:  item
            .variants
            .iter()
            .map(|(f, _)| SelectEntry {
               value: f.as_str().to_owned(),
               label: f.label().to_owned(),
            })
            .collect(),
         selected: Some(item.format.as_str().to_owned()),
      };
      if let Ok(tabs) = Node::create_tabs(TAG_HIST_VARIANT_TABS, &select)
         .or_else(|_| Node::create_segmented(TAG_HIST_VARIANT_TABS, &select))
      {
         wrap.insert(&tabs, None);
      }
   }

   if let Ok(div) = Node::create(TAG_HIST_ROOT, &Component::Divider) {
      wrap.insert(&div, None);
   }
   if let Some(content) = build_summary_content(TAG_HIST_ROOT, item) {
      wrap.insert(&content, None);
   }
   Some(wrap)
}

fn clip_label(text: &str, max_width: usize) -> String {
   let char_width = |c: char| if c.is_ascii() { 1 } else { 2 };
   let total: usize = text.chars().map(char_width).sum();
   if total <= max_width {
      return text.to_owned();
   }
   let mut out = String::new();
   let mut used = 0usize;
   let budget = max_width.saturating_sub(1);
   for ch in text.chars() {
      let w = char_width(ch);
      if used + w > budget {
         break;
      }
      out.push(ch);
      used += w;
   }
   out.push('…');
   out
}

fn group_indices<T>(items: &[T], mut group_of: impl FnMut(&T) -> &str) -> Vec<(String, Vec<usize>)> {
   let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
   for (i, item) in items.iter().take(20).enumerate() {
      let raw = group_of(item).trim();
      let key = if raw.is_empty() { "Other" } else { raw };
      if let Some((_, list)) = groups.iter_mut().find(|(k, _)| k == key) {
         list.push(i);
      } else {
         groups.push((key.to_owned(), vec![i]));
      }
   }
   groups
}

fn history_row_button(item: &SummaryResult, offset_sec: i32, active: bool) -> Component {
   let name = clip_label(&item.channel_title, 14);
   Component::Button(Button {
      label:    format!("{name} · {}", format_short_datetime(item.created_at, offset_sec)),
      icon:     None,
      style:    ButtonStyle::Ghost,
      active,
      disabled: false,
   })
}

pub fn open_history_dialog(
   root_tag: u32,
   items: &[SummaryResult],
   selected: usize,
   offset_sec: i32,
   has_webhook: bool,
) -> Result<HistoryView, String> {
   let root = Node::create(root_tag, &col(Space::Sm)).map_err(|e| format!("{e:?}"))?;
   let mut row_buttons = Vec::new();
   let mut detail_slot = None;
   let mut detail_node = None;
   let mut split = false;

   if items.is_empty() {
      if let Some(t) = text_node(TAG_HIST_ROOT, "No saved summaries yet.", TextStyle::Muted) {
         root.insert(&t, None);
      }
   } else if let Ok(panes) = Node::create_panes(TAG_HIST_ROOT, 240, 460) {
      // Desktop native 2-column split view grouped by server
      split = true;
      let sel_idx = selected.min(items.len() - 1);
      let left = Node::create(TAG_HIST_ROOT, &col(Space::Md)).map_err(|e| format!("{e:?}"))?;
      let groups = group_indices(items, |it| &it.guild_name);

      for (group_name, indices) in groups {
         let sec = Node::create(TAG_HIST_ROOT, &col(Space::None)).map_err(|e| format!("{e:?}"))?;
         if let Some(hdr) = text_node(TAG_HIST_ROOT, &clip_label(&group_name, 22), TextStyle::Muted) {
            sec.insert(&hdr, None);
         }
         for i in indices {
            let item = &items[i];
            let active = i == sel_idx;
            let btn = Node::create(
               TAG_HIST_SELECT_BASE + i as u32,
               &history_row_button(item, offset_sec, active),
            )
            .map_err(|e| format!("{e:?}"))?;

            if let Ok(ctx_menu) = Node::create_context_menu(TAG_HIST_ROOT) {
               ctx_menu.insert(&btn, None);
               if let Some(del) = button_node(
                  TAG_HIST_DEL_BASE + i as u32,
                  "Delete",
                  Some("Trash"),
                  ButtonStyle::Danger,
                  false,
                  false,
               ) {
                  ctx_menu.insert(&del, None);
               }
               sec.insert(&ctx_menu, None);
            } else {
               sec.insert(&btn, None);
            }
            row_buttons.push((i, btn));
         }
         left.insert(&sec, None);
      }

      let right = Node::create(TAG_HIST_ROOT, &col(Space::Sm)).map_err(|e| format!("{e:?}"))?;
      let initial_detail = build_history_detail(&items[sel_idx], offset_sec);
      if let Some(d) = &initial_detail {
         right.insert(d, None);
      }

      panes.insert(&left, None);
      panes.insert(&right, None);
      root.insert(&panes, None);

      detail_slot = Some(right);
      detail_node = initial_detail;
   } else {
      // Phone single-column fallback
      let scroll = Node::create(
         TAG_HIST_ROOT,
         &Component::Scroll(Scroll {
            max_height: Some(420),
            columns:    1,
         }),
      )
      .map_err(|e| format!("{e:?}"))?;
      let list = Node::create(TAG_HIST_ROOT, &col(Space::Xs)).map_err(|e| format!("{e:?}"))?;
      for (i, item) in items.iter().take(20).enumerate() {
         if i > 0
            && let Ok(div) = Node::create(TAG_HIST_ROOT, &Component::Divider)
         {
            list.insert(&div, None);
         }
         let row_col = Node::create(TAG_HIST_ROOT, &col(Space::Xs)).map_err(|e| format!("{e:?}"))?;
         if let Some(h) = text_node(TAG_HIST_ROOT, &item.channel_title, TextStyle::Heading) {
            row_col.insert(&h, None);
         }
         let meta = format!(
            "{} · {} messages · {}",
            item.format.label(),
            item.message_count,
            format_short_datetime(item.created_at, offset_sec)
         );
         if let Some(m) = text_node(TAG_HIST_ROOT, &meta, TextStyle::Muted) {
            row_col.insert(&m, None);
         }
         let actions = Node::create(TAG_HIST_ROOT, &row(Space::Xs, false)).map_err(|e| format!("{e:?}"))?;
         if let Some(open_btn) = button_node(
            TAG_HIST_SELECT_BASE + i as u32,
            "Open",
            None,
            ButtonStyle::Secondary,
            false,
            false,
         ) {
            actions.insert(&open_btn, None);
         }
         if let Some(del_btn) = button_node(
            TAG_HIST_DEL_BASE + i as u32,
            "Delete",
            Some("Trash"),
            ButtonStyle::Icon,
            false,
            false,
         ) {
            actions.insert(&del_btn, None);
         }
         row_col.insert(&actions, None);
         list.insert(&row_col, None);
      }
      scroll.insert(&list, None);
      root.insert(&scroll, None);
   }

   let footer = Node::create(TAG_HIST_ROOT, &row(Space::Sm, false)).map_err(|e| format!("{e:?}"))?;
   if !items.is_empty()
      && let Some(b) = button_node(TAG_HIST_FOOTER_CLEAR, "Clear All", None, ButtonStyle::Danger, false, false)
   {
      footer.insert(&b, None);
   }
   if let Some(b) = button_node(TAG_HIST_FOOTER_BACK, "Back", None, ButtonStyle::Ghost, false, false) {
      footer.insert(&b, None);
   }
   if split
      && !items.is_empty()
      && has_webhook
      && let Some(b) = button_node(
         TAG_HIST_FOOTER_WEBHOOK,
         "Send to Webhook",
         None,
         ButtonStyle::Secondary,
         false,
         false,
      )
   {
      footer.insert(&b, None);
   }
   if split
      && !items.is_empty()
      && let Some(b) = button_node(TAG_HIST_FOOTER_COPY, "Copy", None, ButtonStyle::Primary, false, false)
   {
      footer.insert(&b, None);
   }

   let dialog = open_dialog(
      &Dialog {
         title:    "History".to_owned(),
         subtitle: Some("Recent summaries saved locally".to_owned()),
         size:     if split { DialogSize::Large } else { DialogSize::Medium },
      },
      &root,
      Some(&footer),
   )
   .map_err(|e| format!("{e:?}"))?;

   Ok(HistoryView {
      _dialog: dialog,
      root_tag,
      split,
      row_buttons,
      detail_slot,
      detail_node,
   })
}

pub fn select_history_item(
   view: &mut HistoryView,
   items: &[SummaryResult],
   selected: usize,
   offset_sec: i32,
) {
   if !view.split || items.is_empty() {
      return;
   }
   let sel_idx = selected.min(items.len() - 1);
   for (idx, btn) in &view.row_buttons {
      if let Some(item) = items.get(*idx) {
         let _ = btn.update(&history_row_button(item, offset_sec, *idx == sel_idx));
      }
   }
   if let Some(slot) = &view.detail_slot {
      if let Some(old) = view.detail_node.take() {
         slot.remove(&old);
      }
      if let Some(next) = build_history_detail(&items[sel_idx], offset_sec) {
         slot.insert(&next, None);
         view.detail_node = Some(next);
      }
   }
}

fn auto_caption_text(rule: &AutoRule) -> String {
   match rule.trigger_kind {
      AutoTriggerKind::Interval => {
         format!(
            "Every {} (runs if ≥{MIN_AUTO_MESSAGES} new messages)",
            format_interval_label(rule.interval_minutes)
         )
      },
      AutoTriggerKind::Messages => {
         format!("Every {} new messages", rule.message_threshold.clamp(100, 500))
      },
   }
}

fn auto_sidebar_button(entry: &AutoChannelEntry, active: bool) -> Component {
   let (max_w, status) = if entry.rule.enabled {
      match entry.rule.trigger_kind {
         AutoTriggerKind::Interval => (15, format_interval_label(entry.rule.interval_minutes)),
         AutoTriggerKind::Messages => (12, format!("{} msgs", entry.rule.message_threshold)),
      }
   } else {
      (16, "Off".to_owned())
   };
   let name = clip_label(&entry.rule.channel_title, max_w);
   Component::Button(Button {
      label:    format!("{name} · {status}"),
      icon:     None,
      style:    ButtonStyle::Ghost,
      active,
      disabled: false,
   })
}

fn build_auto_detail(state: &AutoState) -> Option<(Node, Option<Node>)> {
   let wrap = Node::create(TAG_AUTO_ROOT, &col(Space::Md)).ok()?;
   let Some(entry) = state.current() else {
      if let Some(t) = text_node(
         TAG_AUTO_ROOT,
         "Open any channel and click Auto-Summarize to add it here.",
         TextStyle::Muted,
      ) {
         wrap.insert(&t, None);
      }
      return Some((wrap, None));
   };

   let mut caption_node = None;

   let header = Node::create(TAG_AUTO_ROOT, &col(Space::None)).ok()?;
   if let Some(h) = text_node(TAG_AUTO_ROOT, &entry.rule.channel_title, TextStyle::Heading) {
      header.insert(&h, None);
   }
   let guild_prefix =
      if !entry.rule.guild_name.is_empty() && entry.rule.guild_name != "Direct Messages" {
         format!("{} · ", entry.rule.guild_name)
      } else {
         String::new()
      };
   let sub = if entry.rule.enabled {
      match entry.buffered_count {
         0 => format!("{guild_prefix}No messages queued yet"),
         1 => format!("{guild_prefix}1 message queued"),
         n => format!("{guild_prefix}{n} messages queued"),
      }
   } else {
      format!("{guild_prefix}Automatically summarizes new messages while Discord is open.")
   };
   if let Some(s) = text_node(TAG_AUTO_ROOT, &sub, TextStyle::Muted) {
      header.insert(&s, None);
   }
   wrap.insert(&header, None);

   if let Ok(toggle) = Node::create(
      TAG_AUTO_ENABLE_TOGGLE,
      &Component::Toggle(Toggle {
         label: "Enable auto-summarize".to_owned(),
         on:    entry.rule.enabled,
      }),
   ) {
      wrap.insert(&toggle, None);
   }

   if entry.rule.enabled {
      let trigger_entries: Vec<SelectEntry> = AutoTriggerKind::ALL
         .iter()
         .map(|k| SelectEntry {
            value: k.as_str().to_owned(),
            label: k.label().to_owned(),
         })
         .collect();
      if let Ok(seg) = Node::create_segmented(
         TAG_AUTO_TRIGGER_SEG,
         &Select {
            entries:  trigger_entries,
            selected: Some(entry.rule.trigger_kind.as_str().to_owned()),
         },
      ) {
         wrap.insert(&seg, None);
      }

      let val_col = Node::create(TAG_AUTO_ROOT, &col(Space::Xs)).ok()?;
      if let Some(cap) = text_node(TAG_AUTO_ROOT, &auto_caption_text(&entry.rule), TextStyle::Muted) {
         val_col.insert(&cap, None);
         caption_node = Some(cap);
      }
      let slider = match entry.rule.trigger_kind {
         AutoTriggerKind::Interval => Slider {
            min: 1.0,
            max: 24.0,
            step: 1.0,
            value: ((entry.rule.interval_minutes.clamp(60, 1440) + 30) / 60).clamp(1, 24) as f32,
            marks: vec![
               SliderMark { value: 1.0, label: Some("1h".to_owned()) },
               SliderMark { value: 6.0, label: Some("6h".to_owned()) },
               SliderMark { value: 12.0, label: Some("12h".to_owned()) },
               SliderMark { value: 24.0, label: Some("24h".to_owned()) },
            ],
         },
         AutoTriggerKind::Messages => Slider {
            min: 100.0,
            max: 500.0,
            step: 50.0,
            value: entry.rule.message_threshold.clamp(100, 500) as f32,
            marks: vec![
               SliderMark { value: 100.0, label: Some("100".to_owned()) },
               SliderMark { value: 200.0, label: Some("200".to_owned()) },
               SliderMark { value: 300.0, label: Some("300".to_owned()) },
               SliderMark { value: 400.0, label: Some("400".to_owned()) },
               SliderMark { value: 500.0, label: Some("500".to_owned()) },
            ],
         },
      };
      if let Ok(s) = Node::create_slider(TAG_AUTO_VALUE_SLIDER, &slider) {
         val_col.insert(&s, None);
      }
      wrap.insert(&val_col, None);

      if state.has_webhook {
         if let Ok(div) = Node::create(TAG_AUTO_ROOT, &Component::Divider) {
            wrap.insert(&div, None);
         }
         let wh_col = Node::create(TAG_AUTO_ROOT, &col(Space::Xs)).ok()?;
         if let Some(lbl) = text_node(TAG_AUTO_ROOT, "Auto-send to Discord Webhook", TextStyle::Muted) {
            wh_col.insert(&lbl, None);
         }
         let selected_wh = entry
            .rule
            .webhook_tab
            .map_or("off", SummaryFormat::as_str)
            .to_owned();
         let wh_entries = vec![
            SelectEntry { value: "off".to_owned(), label: "Off".to_owned() },
            SelectEntry { value: "topics".to_owned(), label: "Topics".to_owned() },
            SelectEntry { value: "time".to_owned(), label: "Time".to_owned() },
            SelectEntry { value: "tldr".to_owned(), label: "TL;DR".to_owned() },
            SelectEntry { value: "decisions".to_owned(), label: "Decisions".to_owned() },
         ];
         if let Ok(seg) = Node::create_segmented(
            TAG_AUTO_WEBHOOK_SEG,
            &Select {
               entries:  wh_entries,
               selected: Some(selected_wh),
            },
         ) {
            wh_col.insert(&seg, None);
         }
         wrap.insert(&wh_col, None);
      }

      if entry.buffered_count > 0
         && let Ok(act_row) = Node::create(TAG_AUTO_ROOT, &row(Space::Xs, false))
         && let Some(btn) = button_node(
            TAG_AUTO_RUN_NOW,
            &format!("Summarize {} buffered now", entry.buffered_count),
            None,
            ButtonStyle::Secondary,
            false,
            false,
         )
      {
         act_row.insert(&btn, None);
         wrap.insert(&act_row, None);
      }
   }

   Some((wrap, caption_node))
}

pub fn open_auto_dialog(root_tag: u32, state: &AutoState) -> Result<AutoView, String> {
   let root = Node::create(root_tag, &col(Space::Sm)).map_err(|e| format!("{e:?}"))?;
   let mut row_buttons = Vec::new();
   let mut split = false;

   let detail_slot = Node::create(TAG_AUTO_ROOT, &col(Space::None)).map_err(|e| format!("{e:?}"))?;
   let (detail_inner, value_caption) = match build_auto_detail(state) {
      Some((inner, cap)) => {
         detail_slot.insert(&inner, None);
         (Some(inner), cap)
      },
      None => (None, None),
   };

   if !state.entries.is_empty()
      && let Ok(panes) = Node::create_panes(TAG_AUTO_ROOT, 230, 420)
   {
      split = true;
      let left = Node::create(TAG_AUTO_ROOT, &col(Space::Md)).map_err(|e| format!("{e:?}"))?;
      let groups = group_indices(&state.entries, |e| &e.rule.guild_name);

      for (group_name, indices) in groups {
         let sec = Node::create(TAG_AUTO_ROOT, &col(Space::None)).map_err(|e| format!("{e:?}"))?;
         if let Some(hdr) = text_node(TAG_AUTO_ROOT, &clip_label(&group_name, 20), TextStyle::Muted) {
            sec.insert(&hdr, None);
         }
         for i in indices {
            let entry = &state.entries[i];
            let active = i == state.selected;
            let btn = Node::create(
               TAG_AUTO_SELECT_BASE + i as u32,
               &auto_sidebar_button(entry, active),
            )
            .map_err(|e| format!("{e:?}"))?;
            if let Ok(ctx_menu) = Node::create_context_menu(TAG_AUTO_ROOT) {
               ctx_menu.insert(&btn, None);
               if let Some(del) = button_node(
                  TAG_AUTO_DEL_BASE + i as u32,
                  "Remove",
                  Some("Trash"),
                  ButtonStyle::Danger,
                  false,
                  false,
               ) {
                  ctx_menu.insert(&del, None);
               }
               sec.insert(&ctx_menu, None);
            } else {
               sec.insert(&btn, None);
            }
            row_buttons.push((i, btn));
         }
         left.insert(&sec, None);
      }
      panes.insert(&left, None);
      panes.insert(&detail_slot, None);
      root.insert(&panes, None);
   } else {
      root.insert(&detail_slot, None);
   }

   let footer = Node::create(TAG_AUTO_ROOT, &row(Space::Sm, false)).map_err(|e| format!("{e:?}"))?;
   if let Some(b) = button_node(TAG_AUTO_FOOTER_BACK, "Back", None, ButtonStyle::Ghost, false, false) {
      footer.insert(&b, None);
   }
   if let Some(b) = button_node(TAG_AUTO_FOOTER_DONE, "Done", None, ButtonStyle::Primary, false, false) {
      footer.insert(&b, None);
   }

   let active_count = state.entries.iter().filter(|e| e.rule.enabled).count();
   let subtitle = match active_count {
      0 => "Manage automatic channel summaries".to_owned(),
      1 => "1 active channel".to_owned(),
      n => format!("{n} active channels"),
   };

   let dialog = open_dialog(
      &Dialog {
         title:    "Auto-Summarize".to_owned(),
         subtitle: Some(subtitle),
         size:     if split { DialogSize::Large } else { DialogSize::Medium },
      },
      &root,
      Some(&footer),
   )
   .map_err(|e| format!("{e:?}"))?;

   Ok(AutoView {
      _dialog: dialog,
      root_tag,
      split,
      row_buttons,
      detail_slot,
      detail_inner,
      value_caption,
   })
}

pub fn refresh_auto_view(view: &mut AutoView, state: &AutoState) {
   if view.split {
      for (idx, btn) in &view.row_buttons {
         if let Some(entry) = state.entries.get(*idx) {
            let _ = btn.update(&auto_sidebar_button(entry, *idx == state.selected));
         }
      }
   }
   if let Some(old) = view.detail_inner.take() {
      view.detail_slot.remove(&old);
   }
   view.value_caption = None;
   if let Some((next, cap)) = build_auto_detail(state) {
      view.detail_slot.insert(&next, None);
      view.detail_inner = Some(next);
      view.value_caption = cap;
   }
}

pub fn update_auto_caption(view: &mut AutoView, state: &AutoState) {
   if let Some(entry) = state.current() {
      if let Some(cap) = &view.value_caption {
         let _ = cap.update(&Component::Text(Text {
            value: auto_caption_text(&entry.rule),
            style: TextStyle::Muted,
            color: None,
         }));
      }
      if view.split
         && let Some((_, btn)) = view.row_buttons.iter().find(|(idx, _)| *idx == state.selected)
      {
         let _ = btn.update(&auto_sidebar_button(entry, true));
      }
   }
}
