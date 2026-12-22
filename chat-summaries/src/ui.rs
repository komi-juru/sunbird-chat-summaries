use crate::core::{
   CollectMode,
   MESSAGE_COUNTS,
   SummaryFormat,
   TIME_RANGES,
   format_clock,
   is_segment_header,
   mentions_to_names,
   parse_topic,
};
use crate::sunbird::plugin::ui::{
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
   open_dialog,
};

// Top-level action tags
pub const TAG_HEADER_BTN: u32 = 1;
pub const TAG_MENU_CHANNEL: u32 = 2;

// Summarize dialog tags
pub const TAG_DASH_ROOT: u32 = 100;
pub const TAG_DASH_MODE_SEG: u32 = 101;
pub const TAG_DASH_MODE_BTN_BASE: u32 = 102; // 102..=105 (mobile fallback)
pub const TAG_DASH_VALUE_SLIDER: u32 = 106;
pub const TAG_DASH_VALUE_BTN_BASE: u32 = 107; // 107..=111 (mobile fallback)
pub const TAG_DASH_FORMAT_SEG: u32 = 112;
pub const TAG_DASH_FORMAT_BTN_BASE: u32 = 113; // 113..=116 (mobile fallback)
pub const TAG_DASH_FOOTER_CANCEL: u32 = 120;
pub const TAG_DASH_FOOTER_RUN: u32 = 121;

// Result dialog tags
pub const TAG_RES_ROOT: u32 = 200;
pub const TAG_RES_FOOTER_COPY: u32 = 201;

#[derive(Clone, Debug)]
pub struct DashboardState {
   pub channel_id:        u64,
   pub subtitle:          String,
   pub has_unread:        bool,
   pub unread_mentions:   u64,
   pub last_summary_time: Option<String>,
   pub mode:              CollectMode,
   pub count_index:       usize,
   pub time_index:        usize,
   pub format:            SummaryFormat,
   pub busy:              bool,
   pub progress_value:    f32,
   pub status_text:       String,
}

#[derive(Clone, Debug)]
pub struct SummaryResult {
   pub channel_title: String,
   pub summary:       String,
   pub message_count: usize,
   pub first_ts:      u64,
   pub last_ts:       u64,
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
}

pub struct DashboardView {
   pub _dialog:        Mounted,
   pub value_slot:     Node,
   pub value_inner:    Option<Node>,
   pub value_caption:  Option<Node>,
   pub progress_slot:  Node,
   pub progress_inner: Option<Node>,
   pub progress_bar:   Option<Node>,
   pub progress_label: Option<Node>,
   pub footer:         Node,
   pub footer_button:  Option<Node>,
}

pub struct ResultView {
   pub _dialog: Mounted,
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

fn button_node(tag: u32, label: &str, style: ButtonStyle, active: bool, disabled: bool) -> Option<Node> {
   Node::create(
      tag,
      &Component::Button(Button {
         label: label.to_owned(),
         icon: None,
         style,
         active,
         disabled,
      }),
   )
   .ok()
}

fn scope_caption_text(state: &DashboardState) -> Option<String> {
   match state.mode {
      CollectMode::Count => {
         let count = MESSAGE_COUNTS[state.count_index.min(MESSAGE_COUNTS.len() - 1)];
         Some(format!("Latest {count} messages"))
      },
      CollectMode::Time => {
         let hours = TIME_RANGES[state.time_index.min(TIME_RANGES.len() - 1)];
         let unit = if hours == 1 { "hour" } else { "hours" };
         Some(format!("Last {hours} {unit}"))
      },
      CollectMode::Unread | CollectMode::SinceLast => None,
   }
}

fn build_scope_control(state: &DashboardState) -> Option<(Node, Option<Node>)> {
   let wrap = Node::create(TAG_DASH_ROOT, &col(Space::Xs)).ok()?;
   let mut caption_node = None;

   match state.mode {
      CollectMode::Count => {
         let idx = state.count_index.min(MESSAGE_COUNTS.len() - 1);
         if let Some(text) = scope_caption_text(state)
            && let Some(caption) = text_node(TAG_DASH_ROOT, &text, TextStyle::Muted)
         {
            wrap.insert(&caption, None);
            caption_node = Some(caption);
         }

         let marks: Vec<SliderMark> = MESSAGE_COUNTS
            .iter()
            .enumerate()
            .map(|(i, &c)| SliderMark {
               value: i as f32,
               label: Some(if c >= 1000 {
                  format!("{}k", c / 1000)
               } else {
                  c.to_string()
               }),
            })
            .collect();

         if let Ok(slider) = Node::create_slider(
            TAG_DASH_VALUE_SLIDER,
            &Slider {
               min: 0.0,
               max: (MESSAGE_COUNTS.len() - 1) as f32,
               step: 1.0,
               value: idx as f32,
               marks,
            },
         ) {
            wrap.insert(&slider, None);
         } else {
            let btns = Node::create(TAG_DASH_ROOT, &row(Space::Xs, true)).ok()?;
            for (i, &c) in MESSAGE_COUNTS.iter().enumerate() {
               if let Some(b) = button_node(
                  TAG_DASH_VALUE_BTN_BASE + i as u32,
                  &c.to_string(),
                  if i == idx { ButtonStyle::Primary } else { ButtonStyle::Pill },
                  i == idx,
                  state.busy,
               ) {
                  btns.insert(&b, None);
               }
            }
            wrap.insert(&btns, None);
         }
      },
      CollectMode::Time => {
         let idx = state.time_index.min(TIME_RANGES.len() - 1);
         if let Some(text) = scope_caption_text(state)
            && let Some(caption) = text_node(TAG_DASH_ROOT, &text, TextStyle::Muted)
         {
            wrap.insert(&caption, None);
            caption_node = Some(caption);
         }

         let marks: Vec<SliderMark> = TIME_RANGES
            .iter()
            .enumerate()
            .map(|(i, &h)| SliderMark {
               value: i as f32,
               label: Some(format!("{h}h")),
            })
            .collect();

         if let Ok(slider) = Node::create_slider(
            TAG_DASH_VALUE_SLIDER,
            &Slider {
               min: 0.0,
               max: (TIME_RANGES.len() - 1) as f32,
               step: 1.0,
               value: idx as f32,
               marks,
            },
         ) {
            wrap.insert(&slider, None);
         } else {
            let btns = Node::create(TAG_DASH_ROOT, &row(Space::Xs, true)).ok()?;
            for (i, &h) in TIME_RANGES.iter().enumerate() {
               if let Some(b) = button_node(
                  TAG_DASH_VALUE_BTN_BASE + i as u32,
                  &format!("{h}h"),
                  if i == idx { ButtonStyle::Primary } else { ButtonStyle::Pill },
                  i == idx,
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

fn set_dashboard_footer(footer: &Node, slot: &mut Option<Node>, busy: bool) {
   if let Some(old) = slot.take() {
      footer.remove(&old);
   }
   let next = if busy {
      button_node(TAG_DASH_FOOTER_CANCEL, "Cancel", ButtonStyle::Danger, false, false)
   } else {
      button_node(TAG_DASH_FOOTER_RUN, "Summarize", ButtonStyle::Primary, false, false)
   };
   if let Some(b) = next {
      footer.insert(&b, None);
      *slot = Some(b);
   }
}

pub fn open_dashboard(state: &DashboardState) -> Result<DashboardView, String> {
   let root = Node::create(TAG_DASH_ROOT, &col(Space::Md)).map_err(|e| format!("{e:?}"))?;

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
      root.insert(&seg, None);
   } else if let Ok(btn_row) = Node::create(TAG_DASH_ROOT, &row(Space::Xs, true)) {
      for (i, m) in CollectMode::ALL.iter().enumerate() {
         if let Some(b) = button_node(
            TAG_DASH_MODE_BTN_BASE + i as u32,
            m.label(),
            if *m == state.mode { ButtonStyle::Primary } else { ButtonStyle::Pill },
            *m == state.mode,
            state.busy,
         ) {
            btn_row.insert(&b, None);
         }
      }
      root.insert(&btn_row, None);
   }

   let value_slot = Node::create(TAG_DASH_ROOT, &col(Space::Xs)).map_err(|e| format!("{e:?}"))?;
   let (value_inner, value_caption) = match build_scope_control(state) {
      Some((inner, cap)) => {
         value_slot.insert(&inner, None);
         (Some(inner), cap)
      },
      None => (None, None),
   };
   root.insert(&value_slot, None);

   if let Ok(div) = Node::create(TAG_DASH_ROOT, &Component::Divider) {
      root.insert(&div, None);
   }

   let fmt_entries: Vec<SelectEntry> = SummaryFormat::ALL
      .iter()
      .map(|f| SelectEntry {
         value: f.as_str().to_owned(),
         label: f.label().to_owned(),
      })
      .collect();
   if let Ok(seg) = Node::create_segmented(
      TAG_DASH_FORMAT_SEG,
      &Select {
         entries:  fmt_entries,
         selected: Some(state.format.as_str().to_owned()),
      },
   ) {
      root.insert(&seg, None);
   } else if let Ok(btn_row) = Node::create(TAG_DASH_ROOT, &row(Space::Xs, true)) {
      for (i, f) in SummaryFormat::ALL.iter().enumerate() {
         if let Some(b) = button_node(
            TAG_DASH_FORMAT_BTN_BASE + i as u32,
            f.label(),
            if *f == state.format { ButtonStyle::Primary } else { ButtonStyle::Pill },
            *f == state.format,
            state.busy,
         ) {
            btn_row.insert(&b, None);
         }
      }
      root.insert(&btn_row, None);
   }

   let progress_slot = Node::create(TAG_DASH_ROOT, &col(Space::Xs)).map_err(|e| format!("{e:?}"))?;
   root.insert(&progress_slot, None);

   let footer = Node::create(TAG_DASH_ROOT, &row(Space::Sm, false)).map_err(|e| format!("{e:?}"))?;
   let mut footer_button = None;
   set_dashboard_footer(&footer, &mut footer_button, state.busy);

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
      value_slot,
      value_inner,
      value_caption,
      progress_slot,
      progress_inner: None,
      progress_bar: None,
      progress_label: None,
      footer,
      footer_button,
   };
   if state.busy {
      update_dashboard_progress(&mut view, state.progress_value, &state.status_text);
   }
   Ok(view)
}

pub fn refresh_dashboard_scope(view: &mut DashboardView, state: &DashboardState) {
   if let Some(old) = view.value_inner.take() {
      view.value_slot.remove(&old);
   }
   view.value_caption = None;
   if let Some((next, cap)) = build_scope_control(state) {
      view.value_slot.insert(&next, None);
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

pub fn refresh_dashboard_footer(view: &mut DashboardView, busy: bool) {
   set_dashboard_footer(&view.footer, &mut view.footer_button, busy);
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
   if let Ok(wrap) = Node::create(TAG_DASH_ROOT, &col(Space::Xs)) {
      if let Ok(div) = Node::create(TAG_DASH_ROOT, &Component::Divider) {
         wrap.insert(&div, None);
      }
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

pub fn open_result_dialog(result: &SummaryResult, offset_sec: i32) -> Result<ResultView, String> {
   let root = Node::create(TAG_RES_ROOT, &col(Space::Sm)).map_err(|e| format!("{e:?}"))?;

   let scroll = Node::create(
      TAG_RES_ROOT,
      &Component::Scroll(Scroll {
         max_height: Some(500),
         columns:    1,
      }),
   )
   .map_err(|e| format!("{e:?}"))?;
   let content = Node::create(TAG_RES_ROOT, &col(Space::Sm)).map_err(|e| format!("{e:?}"))?;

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
            && let Ok(div) = Node::create(TAG_RES_ROOT, &Component::Divider)
         {
            content.insert(&div, None);
         }
         let clean_header = trimmed.trim_start_matches('🕒').trim();
         if let Some(h) = text_node(TAG_RES_ROOT, clean_header, TextStyle::Label) {
            content.insert(&h, None);
         }
         has_any_block = true;
      } else if let Some(topic) = parse_topic(trimmed) {
         flush_section(&mut current_section, &content);
         if has_any_block
            && let Ok(div) = Node::create(TAG_RES_ROOT, &Component::Divider)
         {
            content.insert(&div, None);
         }
         let section = Node::create(TAG_RES_ROOT, &col(Space::Xs)).map_err(|e| format!("{e:?}"))?;
         let safe_topic = mentions_to_names(&topic, |id| result.name_of(id));
         if let Some(h) = text_node(TAG_RES_ROOT, &safe_topic, TextStyle::Heading) {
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

         let line_node = Node::create_markup(TAG_RES_ROOT, &rendered).ok().or_else(|| {
            let fallback = mentions_to_names(&rendered, |id| result.name_of(id));
            text_node(TAG_RES_ROOT, &fallback, TextStyle::Body)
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

   scroll.insert(&content, None);
   root.insert(&scroll, None);

   let footer = Node::create(TAG_RES_ROOT, &row(Space::Sm, false)).map_err(|e| format!("{e:?}"))?;
   if let Some(b) = button_node(TAG_RES_FOOTER_COPY, "Copy", ButtonStyle::Primary, false, false) {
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

   Ok(ResultView { _dialog: dialog })
}
