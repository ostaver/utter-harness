use super::thought_line::{action_icon, requests_tools};
use super::timeline::{ConversationTimeline, collapsed_message_summary, format_message_timestamp};
use crate::app_text::{Language, Notice, term};
use crate::assets::FONT_MONO;
use crate::models::{AgentPhase, Message, Role};
use crate::theme::{
    UtterTheme, ease_glide, hover_mix, mix_shadows, radius, spacing, typography, with_alpha,
};
use crate::ui::animations::{
    HOVER_CARD, HOVER_CONTROL, HOVER_ICON, MotionCue, MotionTrack, ThinkingPanel,
    TimelineCubeVisual, render_dashed_rule, render_matrix_pill, render_ruled_scrollbar,
    render_timeline_rail_canvas,
};
use crate::ui::app::{CompletionOverrides, UtterApp};
use crate::ui::icons::Icon;
use crate::ui::markdown::render_markdown;
use crate::ui::thread_find::FindChange;
use crate::ui::tooltip::ControlHint;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::sync::Arc;
use std::time::Instant;

impl UtterApp {
    pub(super) fn toggle_thinking(&mut self, id: &str, cx: &mut Context<Self>) {
        let open = !self.expanded_thinking.remove(id);
        if open {
            self.expanded_thinking.insert(id.to_owned());
            // Opening history is a reading gesture: keep the header in view
            // instead of following the answer down as the timeline grows.
            self.cancel_tail_glide();
            self.messages_scroll.set_follow_mode(FollowMode::Normal);
        }
        if self.decor_live {
            let previous = self.thinking_panel.take().filter(|p| p.message == id);
            let target = if open { 1.0 } else { 0.0 };
            self.thinking_panel = Some(ThinkingPanel {
                message: id.to_owned(),
                track: MotionTrack::retarget(
                    previous.as_ref().map(|p| p.track),
                    1.0 - target,
                    target,
                    Instant::now(),
                    self.settings.motion,
                    MotionCue::ThinkingPanel,
                ),
                height: previous.map(|p| p.height).unwrap_or_default(),
            });
        }
        cx.notify();
    }
    pub fn render_chat_area(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let text = self.settings.language;
        let theme = self.theme();
        let caret = self.caret_on();
        let find_open = self.thread_find_open;
        let find_anim = self.thread_find_anim;
        let find_visible = find_open || find_anim > 0.01;
        let query = if find_open {
            self.thread_find_query.as_str()
        } else {
            ""
        };
        let active_idx = self
            .active_id
            .as_deref()
            .and_then(|id| self.chats.iter().position(|chat| chat.id == id));
        let active_chat = active_idx.and_then(|idx| self.chats.get(idx));
        let message_count = active_chat.map_or(0, |chat| chat.messages.len());
        // Row rendering is virtualized, so conversation-wide lookups must be
        // shared by all visible rows rather than repeated for each one.
        let split_index = active_chat.and_then(|chat| {
            chat.compaction.as_ref().and_then(|compaction| {
                chat.messages
                    .iter()
                    .position(|message| message.id == compaction.through_message_id)
            })
        });
        let change = self.thread_find.refresh(query, active_chat);
        let filtered = self.thread_find.hits();
        let find_matches = filtered.as_ref().map_or(0, |hits| hits.len());
        let find_input_view = if find_open {
            Some(self.thread_find_input.update(cx, |ti, cx| {
                ti.render_styled(theme, window, cx, px(22.0), typography::SM, caret)
                    .into_any_element()
            }))
        } else if find_visible {
            Some(super::settings::static_input_preview(
                &self.thread_find_input,
                px(22.0),
                typography::SM,
                theme,
                cx,
            ))
        } else {
            None
        };
        let has_messages = message_count > 0;
        let is_filtered = filtered.is_some();
        let count = if is_filtered {
            find_matches
        } else {
            self.activity_rows.refresh(
                active_chat.map_or(&[], |chat| chat.messages.as_slice()),
                split_index,
                self.active_id != self.message_list_chat || change == FindChange::Reset,
            )
        };
        let old_count = self.messages_scroll.item_count();
        if self.active_id != self.message_list_chat || change == FindChange::Reset {
            self.cancel_tail_glide();
            self.message_list_chat.clone_from(&self.active_id);
            // This extra frame is for post-layout height calibration, including in None.
            window.request_animation_frame();
            self.messages_scroll
                .reset_with_uniform_height(count, px(140.0));
            self.messages_scroll.set_follow_mode(if is_filtered {
                FollowMode::Normal
            } else {
                FollowMode::Tail
            });
        } else if let FindChange::Splice { old, count } = change {
            self.messages_scroll.splice(old, count);
            if count > 0 {
                self.messages_scroll = self
                    .messages_scroll
                    .clone()
                    .with_uniform_item_height(px(140.0));
            }
        } else if count != old_count {
            self.messages_scroll.splice(
                count.min(old_count)..old_count,
                count.saturating_sub(old_count),
            );
        }
        // GPUI clears cached heights (including initial hints) on the
        // first prepaint and width changes. Refill them once after layout
        // so the thumb can reach rows we have never drawn.
        let viewport_width = self.messages_scroll.viewport_bounds().size.width;
        if viewport_width != self.message_list_width {
            self.message_list_width = viewport_width;
            self.messages_scroll = self
                .messages_scroll
                .clone()
                .with_uniform_item_height(px(140.));
        }
        let entity = cx.entity().downgrade();
        let scroll_y: f32 = self
            .messages_scroll
            .scroll_px_offset_for_scrollbar()
            .y
            .into();
        let max_scroll_y: f32 = f32::from(self.messages_scroll.max_offset_for_scrollbar().y).abs();
        let viewport_bounds = self.messages_scroll.viewport_bounds();
        let viewport_h: f32 = viewport_bounds.size.height.into();
        let viewport_w: f32 = viewport_bounds.size.width.into();
        let scrollbar_hp = self.hover_p("chat:scrollbar", HOVER_CONTROL, cx);
        let scrollbar_dragging = self.scrollbar_dragging;
        let mode = self.settings.motion;
        let now_local = chrono::Local::now();

        let timeline: Option<Arc<ConversationTimeline>> = if !is_filtered && has_messages {
            active_idx.and_then(|idx| self.chats.get(idx)).map(|chat| {
                Arc::new(ConversationTimeline::build(
                    &chat.messages,
                    &self.activity_rows,
                ))
            })
        } else {
            None
        };
        let show_timeline = timeline.as_ref().is_some_and(|tl| !tl.prompts.is_empty());
        let top_scroll = self.messages_scroll.logical_scroll_top();
        let active_prompt_idx = timeline
            .as_ref()
            .and_then(|tl| tl.active_prompt_index(top_scroll.item_ix));
        let desired_active_idx = self.prompt_glide_target_index().or(active_prompt_idx);
        let now_anim = Instant::now();
        if let Some(next_idx) = desired_active_idx
            && self.timeline_active_target != Some(next_idx)
        {
            self.retarget_timeline_active(next_idx);
            if self.timeline_active_track.is_some() && self.decor_live {
                window.request_animation_frame();
            }
        }
        let active_pos: Option<f32> = self.timeline_active_track.map_or_else(
            || desired_active_idx.map(|i| i as f32),
            |track| Some(track.sample(now_anim, mode, MotionCue::TimelineActive)),
        );
        let live_sticky = if find_open || self.is_prompt_gliding() || !self.is_scrolled_up() {
            None
        } else {
            timeline
                .as_ref()
                .and_then(|tl| {
                    tl.sticky_prompt_for_scroll(
                        top_scroll.item_ix,
                        top_scroll.offset_in_item.into(),
                    )
                })
                .cloned()
        };
        if let Some(marker) = live_sticky.as_ref() {
            self.sticky_prompt_last = Some(marker.clone());
        }
        let sticky_marker = live_sticky
            .as_ref()
            .or(self.sticky_prompt_last.as_ref())
            .cloned();
        let sticky_anim = self.sticky_prompt_anim;
        let show_sticky =
            !is_filtered && !find_visible && sticky_anim > 0.01 && sticky_marker.is_some();
        let needs_rail_clearance = show_timeline && viewport_w > 0.0 && viewport_w < 840.0;
        let timeline_for_rows = timeline.clone();

        let hp_find_close = self.hover_p("msg:find-close", HOVER_ICON, cx);

        div()
            .id("chat-area-wrap")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .on_scroll(cx.listener(|this, _: &ScrollEvent, _, _| {
                this.cancel_tail_glide();
                this.cancel_prompt_glide();
            }))
            .when(scrollbar_dragging, |el| {
                let entity = cx.entity().downgrade();
                el.child(
                    canvas(
                        move |_, _, _| {},
                        move |_, _, window, _| {
                            let move_ent = entity.clone();
                            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                                if phase != DispatchPhase::Capture {
                                    return;
                                }
                                let _ = move_ent.update(cx, |this, cx| {
                                    if !this.scrollbar_dragging {
                                        return;
                                    }
                                    if ev.pressed_button != Some(MouseButton::Left) {
                                        this.scrollbar_dragging = false;
                                        this.messages_scroll.scrollbar_drag_ended();
                                        cx.notify();
                                        return;
                                    }
                                    this.apply_scrollbar_drag(ev.position.y.into());
                                    cx.notify();
                                });
                            });
                            let up_ent = entity.clone();
                            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                                if phase != DispatchPhase::Capture || ev.button != MouseButton::Left
                                {
                                    return;
                                }
                                let _ = up_ent.update(cx, |this, cx| {
                                    if this.scrollbar_dragging {
                                        this.scrollbar_dragging = false;
                                        this.messages_scroll.scrollbar_drag_ended();
                                        cx.notify();
                                    }
                                });
                            });
                        },
                    )
                    .absolute()
                    .size_0(),
                )
            })
            .child(if has_messages && !(is_filtered && find_matches == 0) {
                // GPUI measures only the visible variable-height messages and a
                // small overdraw region. Find addresses hits, not grouped work.
                list(self.messages_scroll.clone(), move |row, _, cx| {
                    entity
                        .update(cx, |this, cx| {
                            let range = match filtered.as_ref() {
                                Some(indices) => {
                                    indices.get(row).map(|hit| hit.index..hit.index + 1)
                                }
                                None => this.activity_rows.range(row),
                            };
                            let Some(range) = range else {
                                return Empty.into_any_element();
                            };
                            let consecutive_agent = timeline_for_rows
                                .as_ref()
                                .and_then(|tl| tl.consecutive_agent_row.get(row).copied())
                                .unwrap_or(false);
                            let new_exchange = timeline_for_rows
                                .as_ref()
                                .and_then(|tl| tl.new_exchange_row.get(row).copied())
                                .unwrap_or(false);
                            div()
                                .w_full()
                                .child(
                                    div()
                                        .mx_auto()
                                        .max_w(px(768.))
                                        .w_full()
                                        .pl(if needs_rail_clearance {
                                            spacing::LOOSE
                                        } else {
                                            spacing::XXXL
                                        })
                                        .pr_6()
                                        .when(row == 0, |el| el.pt_8())
                                        .pb(if row + 1 == count {
                                            px(96.0)
                                        } else {
                                            spacing::XXXL
                                        })
                                        .child(this.render_message_row(
                                            range,
                                            is_filtered,
                                            active_idx,
                                            split_index,
                                            consecutive_agent,
                                            new_exchange,
                                            now_local,
                                            cx,
                                        )),
                                )
                                .into_any_element()
                        })
                        .unwrap_or_else(|_| div().into_any_element())
                })
                .size_full()
                .into_any_element()
            } else if is_filtered && find_matches == 0 {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_size(typography::MD)
                    .text_color(theme.muted)
                    .child(
                        svg()
                            .path("icons/search.svg")
                            .size(px(20.0))
                            .text_color(theme.muted),
                    )
                    .child(text.find_no_matches())
                    .into_any_element()
            } else {
                div()
                    .id("messages-scroller")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .w_full()
                    .px_6()
                    .child(self.render_empty_state(cx))
                    .into_any_element()
            })
            // Left-side Conversation Timeline Bar (antialiased rounded cubes + gliding preview card)
            .when(show_timeline, |el| {
                let tl = timeline.as_ref().unwrap();
                let total_prompts = tl.prompts.len();
                let avail_h = (viewport_h - 112.0).max(120.0);
                let ideal_step = if total_prompts > 1 {
                    (avail_h / total_prompts as f32).clamp(10.0, 15.0)
                } else {
                    15.0
                };
                let cube_base = if ideal_step < 12.0 { 5.8_f32 } else { 7.0_f32 };
                let rail_total_h = ideal_step * total_prompts as f32;
                let rail_top_y = (viewport_h - rail_total_h) * 0.5;
                let blocking = self.has_blocking_modal();

                let mut cube_hps = Vec::with_capacity(total_prompts);
                for marker in &tl.prompts {
                    let hkey = format!("tl:cube:{}", marker.prompt_index);
                    cube_hps.push(self.hover_p(&hkey, HOVER_CONTROL, cx));
                }

                let mut cube_visuals = Vec::with_capacity(total_prompts);
                for (i, &hp) in cube_hps.iter().enumerate() {
                    let active_w = active_pos.map_or(0.0, |pos| {
                        let d = (1.0 - (i as f32 - pos).abs()).clamp(0.0, 1.0);
                        d * d * (3.0 - 2.0 * d)
                    });
                    let prox_w = if mode.animated() {
                        let mut p = 0.0_f32;
                        if i > 0 {
                            p = p.max(cube_hps[i - 1] * 0.38);
                        }
                        if i + 1 < total_prompts {
                            p = p.max(cube_hps[i + 1] * 0.38);
                        }
                        if i > 1 {
                            p = p.max(cube_hps[i - 2] * 0.12);
                        }
                        if i + 2 < total_prompts {
                            p = p.max(cube_hps[i + 2] * 0.12);
                        }
                        p
                    } else {
                        0.0
                    };
                    let press_w = if self.timeline_pressed == Some(i) {
                        1.0
                    } else {
                        0.0
                    };
                    cube_visuals.push(TimelineCubeVisual {
                        hover_p: hp,
                        active_w,
                        prox_w,
                        press_w,
                    });
                }

                let ripple = self.timeline_click_ripple.and_then(|(ridx, at)| {
                    if !mode.animated() {
                        return None;
                    }
                    let p = mode.progress(MotionCue::TimelineRipple, self.motion_age(at));
                    (p < 1.0).then_some((ridx, p))
                });

                let mut rail = div()
                    .id("conversation-timeline-rail")
                    .absolute()
                    .left(px(5.0))
                    .top(px(48.0))
                    .bottom(px(48.0))
                    .w(px(26.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if !*hovered {
                            let mut changed = false;
                            if this.timeline_hovered.is_some() {
                                this.timeline_hovered = None;
                                changed = true;
                            }
                            if this.timeline_pressed.is_some() {
                                this.timeline_pressed = None;
                                changed = true;
                            }
                            if changed {
                                cx.notify();
                            }
                        }
                    }))
                    .child(render_timeline_rail_canvas(
                        theme,
                        cube_visuals,
                        ideal_step,
                        cube_base,
                        ripple,
                    ));

                for marker in &tl.prompts {
                    let pidx = marker.prompt_index;
                    let row_idx = marker.row_index;
                    let msg_id = marker.message_id.clone();
                    let hkey = format!("tl:cube:{pidx}");

                    rail = rail.child(
                        div()
                            .id(("timeline-cube", pidx))
                            .role(gpui::Role::Button)
                            .aria_label(marker.prompt_excerpt.clone())
                            .cursor_pointer()
                            .w(px(26.0))
                            .h(px(ideal_step))
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                this.set_hover(&hkey, *hovered, cx);
                                if *hovered {
                                    let switched =
                                        this.timeline_last_hovered.is_some_and(|prev| prev != pidx)
                                            && this.timeline_hover_anim > 0.02;
                                    this.timeline_hovered = Some(pidx);
                                    this.timeline_last_hovered = Some(pidx);
                                    if switched && this.settings.motion.animated() {
                                        this.timeline_card_swap = Some(Instant::now());
                                    }
                                    cx.notify();
                                } else {
                                    if this.timeline_hovered == Some(pidx) {
                                        this.timeline_hovered = None;
                                    }
                                    if this.timeline_pressed == Some(pidx) {
                                        this.timeline_pressed = None;
                                    }
                                    cx.notify();
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    window.prevent_default();
                                    this.timeline_pressed = Some(pidx);
                                    cx.notify();
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if this.timeline_pressed == Some(pidx) {
                                        this.timeline_pressed = None;
                                        cx.notify();
                                    }
                                }),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.timeline_pressed = None;
                                if this.settings.motion.animated() {
                                    this.timeline_click_ripple = Some((pidx, Instant::now()));
                                }
                                this.jump_to_prompt_row(
                                    row_idx,
                                    Some(pidx),
                                    Some(msg_id.clone()),
                                    cx,
                                );
                            })),
                    );
                }

                let preview_idx = self.timeline_hovered.or(self.timeline_last_hovered);
                let preview_anim = self.timeline_hover_anim;
                let preview_card = if !blocking
                    && preview_anim > 0.01
                    && let Some(pidx) = preview_idx
                    && let Some(marker) = tl.prompts.get(pidx)
                {
                    let eased = ease_glide(preview_anim);
                    let fade = crate::theme::ease_reveal(preview_anim);
                    let cube_center_y = rail_top_y + (pidx as f32 + 0.5) * ideal_step;
                    let target_card_y =
                        (cube_center_y - 62.0).clamp(52.0, (viewport_h - 176.0).max(52.0));
                    let card_top = if !mode.animated() {
                        self.timeline_card_y = None;
                        self.timeline_card_y_target = Some(target_card_y);
                        target_card_y
                    } else {
                        match self.timeline_card_y_target {
                            None => {
                                self.timeline_card_y_target = Some(target_card_y);
                                self.timeline_card_y = None;
                                target_card_y
                            }
                            Some(prev_y) if (prev_y - target_card_y).abs() > 0.5 => {
                                self.timeline_card_y = Some(MotionTrack::retarget(
                                    self.timeline_card_y,
                                    prev_y,
                                    target_card_y,
                                    now_anim,
                                    mode,
                                    MotionCue::TimelineGlide,
                                ));
                                self.timeline_card_y_target = Some(target_card_y);
                                if self.decor_live {
                                    window.request_animation_frame();
                                }
                                self.timeline_card_y.map_or(target_card_y, |t| {
                                    t.sample(now_anim, mode, MotionCue::TimelineGlide)
                                })
                            }
                            Some(_) => self.timeline_card_y.map_or(target_card_y, |t| {
                                t.sample(now_anim, mode, MotionCue::TimelineGlide)
                            }),
                        }
                    };
                    let left_px = 36.0 - (1.0 - eased) * mode.travel(12.0, 4.0);
                    let lift_px = (1.0 - eased) * mode.travel(3.0, 1.0);
                    let swap_p = self.timeline_card_swap.map_or(1.0, |at| {
                        ease_glide(mode.progress(MotionCue::TimelineContent, self.motion_age(at)))
                    });
                    let content_opacity = 0.72 + 0.28 * swap_p;
                    let content_shift = (1.0 - swap_p) * mode.travel(2.5, 1.0);
                    let ts = marker
                        .created_at
                        .and_then(|ms| format_message_timestamp(ms, now_local));
                    let reply_line = marker
                        .reply_excerpt
                        .clone()
                        .unwrap_or_else(|| text.timeline_awaiting_reply().to_owned());

                    Some(
                        div()
                            .id("conversation-timeline-preview")
                            .absolute()
                            .left(px(left_px))
                            .top(px(card_top + lift_px))
                            .w(px(320.0))
                            .opacity(fade)
                            .rounded(radius::LG)
                            .border(px(theme.border_width()))
                            .border_color(theme.border_strong())
                            .bg(theme.surface)
                            .shadow(crate::theme::scale_shadows(&theme.shadow_lg(), fade))
                            .px_4()
                            .py_3()
                            .child(
                                div()
                                    .pt(px(content_shift))
                                    .opacity(content_opacity)
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(typography::MD)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .line_height(typography::LEADING_SNUG)
                                            .text_color(theme.fg)
                                            .child(marker.prompt_excerpt.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(typography::SM)
                                            .line_height(typography::LEADING_SNUG)
                                            .text_color(theme.muted)
                                            .child(reply_line),
                                    )
                                    .child(
                                        div()
                                            .mt_0p5()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_3()
                                            .font_family(FONT_MONO)
                                            .text_size(typography::CAPTION)
                                            .text_color(with_alpha(theme.muted, 0.88))
                                            .child(text.timeline_prompt_of(
                                                marker.prompt_index + 1,
                                                total_prompts,
                                            ))
                                            .when_some(ts, |b, ts| b.child(ts)),
                                    ),
                            ),
                    )
                } else {
                    None
                };

                el.child(rail).children(preview_card)
            })
            // Sticky User Prompt bar when scrolled into a long response
            .when(show_sticky, |el| {
                let marker = sticky_marker.as_ref().unwrap();
                let total_prompts = timeline.as_ref().map_or(1, |tl| tl.prompts.len().max(1));
                let eased = ease_glide(sticky_anim);
                let fade = crate::theme::ease_reveal(sticky_anim);
                let top_px = 8.0 - (1.0 - eased) * mode.travel(10.0, 4.0);
                let row_idx = marker.row_index;
                let marker_pidx = marker.prompt_index;
                let msg_id = marker.message_id.clone();
                let can_prev = marker.prompt_index > 0;
                let can_next = marker.prompt_index + 1 < total_prompts;
                let ts = marker
                    .created_at
                    .and_then(|ms| format_message_timestamp(ms, now_local));
                let hp_jump = self.hover_p("sticky:jump", HOVER_CONTROL, cx);
                let hp_prev = self.hover_p("sticky:prev", HOVER_ICON, cx);
                let hp_next = self.hover_p("sticky:next", HOVER_ICON, cx);

                el.child(
                    div()
                        .id("sticky-prompt-bar-wrap")
                        .absolute()
                        .top(px(top_px))
                        .left_0()
                        .right_0()
                        .opacity(fade)
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .w_full()
                                .max_w(px(768.0))
                                .pl(if needs_rail_clearance {
                                    px(36.0)
                                } else {
                                    px(24.0)
                                })
                                .pr_6()
                                .child(
                                    div()
                                        .id("sticky-prompt-bar")
                                        .occlude()
                                        .w_full()
                                        .rounded(radius::MD)
                                        .border(px(theme.border_width()))
                                        .border_color(theme.border_strong())
                                        .bg(theme.surface)
                                        .shadow(crate::theme::scale_shadows(
                                            &theme.shadow_md(),
                                            fade,
                                        ))
                                        .px_2p5()
                                        .py_1p5()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .id("sticky-prompt-jump")
                                                .hint(text.timeline_jump_to_prompt(), cx)
                                                .role(gpui::Role::Button)
                                                .cursor_pointer()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .px_1()
                                                .py_0p5()
                                                .rounded(radius::SM)
                                                .bg(hover_mix(
                                                    gpui::rgba(0x00000000),
                                                    theme.surface_2,
                                                    hp_jump,
                                                ))
                                                .on_hover(cx.listener(
                                                    |this, hovered: &bool, _, cx| {
                                                        this.set_hover("sticky:jump", *hovered, cx);
                                                    },
                                                ))
                                                .on_mouse_down(MouseButton::Left, |_, window, _| {
                                                    window.prevent_default()
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.jump_to_prompt_row(
                                                        row_idx,
                                                        Some(marker_pidx),
                                                        Some(msg_id.clone()),
                                                        cx,
                                                    );
                                                }))
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded(radius::XS)
                                                        .bg(theme.surface_2)
                                                        .font_family(FONT_MONO)
                                                        .text_size(typography::MICRO)
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.accent_ink)
                                                        .child(text.timeline_prompt_of(
                                                            marker.prompt_index + 1,
                                                            total_prompts,
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(typography::MD)
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.fg)
                                                        .child(marker.sticky_excerpt.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .flex_shrink_0()
                                                .when_some(ts, |b, ts| {
                                                    b.child(
                                                        div()
                                                            .pr_1()
                                                            .font_family(FONT_MONO)
                                                            .text_size(typography::CAPTION)
                                                            .text_color(theme.muted)
                                                            .child(ts),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .id("sticky-prompt-prev")
                                                        .hint(text.timeline_prev_prompt(), cx)
                                                        .role(gpui::Role::Button)
                                                        .when(can_prev, |b| b.cursor_pointer())
                                                        .flex()
                                                        .size(px(22.0))
                                                        .items_center()
                                                        .justify_center()
                                                        .rounded(radius::SM)
                                                        .bg(hover_mix(
                                                            gpui::rgba(0x00000000),
                                                            theme.surface_2,
                                                            if can_prev { hp_prev } else { 0.0 },
                                                        ))
                                                        .opacity(if can_prev { 1.0 } else { 0.35 })
                                                        .on_hover(cx.listener(
                                                            |this, h: &bool, _, cx| {
                                                                this.set_hover(
                                                                    "sticky:prev",
                                                                    *h,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, window, _| {
                                                                window.prevent_default();
                                                            },
                                                        )
                                                        .when(can_prev, |b| {
                                                            b.on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    this.jump_adjacent_prompt(
                                                                        -1, cx,
                                                                    );
                                                                },
                                                            ))
                                                        })
                                                        .child(
                                                            svg()
                                                                .path("icons/chevron-up.svg")
                                                                .size(px(13.0))
                                                                .text_color(hover_mix(
                                                                    theme.muted,
                                                                    theme.fg,
                                                                    if can_prev {
                                                                        hp_prev
                                                                    } else {
                                                                        0.0
                                                                    },
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id("sticky-prompt-next")
                                                        .hint(text.timeline_next_prompt(), cx)
                                                        .role(gpui::Role::Button)
                                                        .when(can_next, |b| b.cursor_pointer())
                                                        .flex()
                                                        .size(px(22.0))
                                                        .items_center()
                                                        .justify_center()
                                                        .rounded(radius::SM)
                                                        .bg(hover_mix(
                                                            gpui::rgba(0x00000000),
                                                            theme.surface_2,
                                                            if can_next { hp_next } else { 0.0 },
                                                        ))
                                                        .opacity(if can_next { 1.0 } else { 0.35 })
                                                        .on_hover(cx.listener(
                                                            |this, h: &bool, _, cx| {
                                                                this.set_hover(
                                                                    "sticky:next",
                                                                    *h,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, window, _| {
                                                                window.prevent_default();
                                                            },
                                                        )
                                                        .when(can_next, |b| {
                                                            b.on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    this.jump_adjacent_prompt(
                                                                        1, cx,
                                                                    );
                                                                },
                                                            ))
                                                        })
                                                        .child(
                                                            svg()
                                                                .path("icons/chevron-down.svg")
                                                                .size(px(13.0))
                                                                .text_color(hover_mix(
                                                                    theme.muted,
                                                                    theme.fg,
                                                                    if can_next {
                                                                        hp_next
                                                                    } else {
                                                                        0.0
                                                                    },
                                                                )),
                                                        ),
                                                ),
                                        ),
                                ),
                        ),
                )
            })
            // Interactive precision ruled-lines scrollbar (`global.css` lines 194-297)
            .when(has_messages && max_scroll_y > 4.0, |el| {
                el.child(
                    div()
                        .id("ruled-scrollbar")
                        .cursor_pointer()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(2.0))
                        .w(px(12.0))
                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                            this.set_hover("chat:scrollbar", *hovered, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.cancel_tail_glide();
                                this.cancel_prompt_glide();
                                this.scrollbar_dragging = true;
                                this.messages_scroll.scrollbar_drag_started();
                                let bounds = this.messages_scroll.viewport_bounds();
                                let h: f32 = bounds.size.height.into();
                                let oy: f32 = bounds.origin.y.into();
                                let max_y: f32 =
                                    f32::from(this.messages_scroll.max_offset_for_scrollbar().y)
                                        .abs();
                                let mouse_y: f32 = ev.position.y.into();
                                if max_y > 4.0 && h >= 48.0 {
                                    let track_top = oy + 8.0;
                                    let track_h = (h - 16.0).max(16.0);
                                    let viewport_ratio = (h / (h + max_y)).clamp(0.08, 0.85);
                                    let thumb_h = (track_h * viewport_ratio).max(28.0);
                                    let travel = (track_h - thumb_h).max(1.0);
                                    let cur_y = f32::from(
                                        this.messages_scroll.scroll_px_offset_for_scrollbar().y,
                                    );
                                    let cur_frac = (-cur_y / max_y).clamp(0.0, 1.0);
                                    let thumb_top = track_top + cur_frac * travel;
                                    if mouse_y >= thumb_top && mouse_y <= thumb_top + thumb_h {
                                        this.scrollbar_drag_offset = mouse_y - thumb_top;
                                    } else {
                                        this.scrollbar_drag_offset = thumb_h * 0.5;
                                        this.apply_scrollbar_drag(mouse_y);
                                    }
                                }
                                cx.notify();
                            }),
                        )
                        .child(render_ruled_scrollbar(
                            theme,
                            scroll_y,
                            max_scroll_y,
                            scrollbar_hp,
                            scrollbar_dragging,
                        )),
                )
            })
            // Floating Ctrl+F in-conversation find bar
            .when(find_visible, |el| {
                let eased = ease_glide(find_anim);
                let fade = crate::theme::ease_reveal(find_anim);
                let count_label = if !is_filtered {
                    String::new()
                } else {
                    text.find_matches(find_matches)
                };
                el.child(
                    div()
                        .id("thread-find-bar")
                        .when(find_open, |el| el.occlude())
                        .opacity(fade)
                        .absolute()
                        .top(px(12.0 - 10.0 * (1.0 - eased)))
                        .right_5()
                        .w(px(320.0))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1p5()
                        .rounded(radius::MD)
                        .when(theme.contrast, |el| {
                            el.border(px(1.5)).border_color(theme.line_strong)
                        })
                        .bg(theme.surface)
                        .shadow(crate::theme::scale_shadows(&theme.shadow_md(), fade))
                        .child(Icon::Search.render(px(13.0), theme.muted, eased * 0.6))
                        .child(div().flex_1().min_w_0().children(find_input_view))
                        .when(!count_label.is_empty(), |b| {
                            b.child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(FONT_MONO)
                                    .text_size(typography::CAPTION)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if find_matches > 0 {
                                        theme.accent_ink
                                    } else {
                                        theme.muted
                                    })
                                    .child(count_label),
                            )
                        })
                        .child(
                            div()
                                .id("thread-find-close")
                                .role(gpui::Role::Button)
                                .aria_label(text.close_panel())
                                .when(find_open, |el| el.cursor_pointer())
                                .flex()
                                .flex_shrink_0()
                                .size(px(22.0))
                                .items_center()
                                .justify_center()
                                .rounded(radius::SM)
                                .bg(hover_mix(
                                    gpui::rgba(0x00000000),
                                    theme.surface_2,
                                    hp_find_close,
                                ))
                                .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                    this.set_hover("msg:find-close", *h, cx);
                                }))
                                .when(find_open, |el| {
                                    el.on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.thread_find_open = false;
                                        this.thread_find_query.clear();
                                        this.thread_find_input.update(cx, |ti, cx| ti.clear(cx));
                                        let fh = this.composer_input.read(cx).focus_handle.clone();
                                        window.focus(&fh, cx);
                                        cx.notify();
                                    }))
                                })
                                .child(Icon::Close.render(
                                    px(12.0),
                                    hover_mix(theme.muted, theme.fg, hp_find_close),
                                    hp_find_close,
                                )),
                        ),
                )
            })
    }

    fn render_empty_state(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let text = self.settings.language;
        let theme = self.theme();
        let mode = self.settings.motion;
        let age = self.motion_age(self.empty_opened_at);
        let (entrance, rest) = mode.reveal(MotionCue::EmptyHero, age);
        let flight = self.starter_flight.map(|(selected, start)| {
            (
                selected,
                mode.progress(MotionCue::StarterFlight, self.motion_age(start)),
            )
        });
        let show_starters = self.composer_input.read(cx).value.is_empty()
            && self.pending_attachments.is_empty()
            && self.active_chat().is_none_or(|chat| chat.goal.is_none());
        let keyboard_enabled = !self.has_blocking_modal();

        if show_starters && flight.is_none() {
            self.prepare_starters(cx);
        }
        let rows_age = self.motion_age(self.chat_start_suggestions.row_start(self.empty_opened_at));
        let name = self.settings.greeting_name.trim();
        let title = if self.settings.time_of_day_greeting {
            use chrono::Timelike;
            SharedString::from(text.timed_greeting(name, chrono::Local::now().hour()))
        } else if name.is_empty() {
            SharedString::from(text.empty_title())
        } else {
            SharedString::from(text.welcome_title(name))
        };

        div()
            .mx_auto()
            .w_full()
            .max_w(px(768.0))
            .min_h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .flex_grow(1.0)
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .py_5()
                    .gap_6()
                    .opacity(entrance)
                    .top(px(rest * mode.travel(8.0, 2.0)))
                    .child(
                        div()
                            .relative()
                            .size(px(96.0))
                            .child(
                                svg()
                                    .path("utter-swirl.svg")
                                    .size(px(96.0))
                                    .text_color(theme.muted)
                                    .opacity(if theme.contrast { 0.72 } else { 0.42 }),
                            )
                            .child(div().absolute().inset_0().bg(linear_gradient(
                                160.0,
                                linear_color_stop(
                                    with_alpha(
                                        hover_mix(
                                            theme.bg,
                                            theme.grad_stage[1],
                                            theme.gradient_strength,
                                        ),
                                        0.0,
                                    ),
                                    0.12,
                                ),
                                linear_color_stop(
                                    with_alpha(
                                        hover_mix(
                                            theme.bg,
                                            theme.grad_stage[2],
                                            theme.gradient_strength,
                                        ),
                                        if theme.contrast { 0.72 } else { 0.88 },
                                    ),
                                    1.0,
                                ),
                            ))),
                    )
                    .child(
                        div()
                            .text_center()
                            .text_size(typography::DISPLAY)
                            .line_height(typography::LEADING_TIGHT)
                            .font_weight(FontWeight::NORMAL)
                            .text_color(theme.fg)
                            .child(title),
                    ),
            )
            // Reserve the row space while typing so the greeting stays put.
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(if self.settings.chat_start_suggestions {
                        156.0
                    } else {
                        40.0
                    }))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .items_start()
                    .child(
                        div()
                            .w_full()
                            .h(px(28.0))
                            .opacity(entrance)
                            .when(show_starters && flight.is_none(), |el| {
                                el.child(self.starter_toolbar(cx))
                            }),
                    )
                    .when(
                        show_starters || flight.is_some_and(|(_, p)| p < 0.6),
                        |mut list| {
                            for (idx, row) in self.chat_start_suggestions.rows.iter().enumerate() {
                                // Paint-only copies: the composer already owns the entire draft.
                                if let Some((selected, p)) = flight {
                                    let chosen = selected == idx;
                                    let t = (p / if chosen { 0.6 } else { 0.28 }).min(1.0);
                                    let fade = if chosen { (t * 1.8 - 0.8).max(0.0) } else { t };
                                    let distance = if chosen {
                                        112.0 - idx as f32 * 37.0
                                    } else {
                                        -8.0
                                    };
                                    let travel = mode.travel(distance, 4.0) * t * t;
                                    list = list.child(
                                        div()
                                            .h(px(33.0))
                                            .relative()
                                            .top(px(travel))
                                            .left(px(if chosen {
                                                mode.travel(16.0, 0.0)
                                                    * (t * std::f32::consts::PI).sin()
                                            } else {
                                                0.0
                                            }))
                                            .flex()
                                            .items_center()
                                            .gap_2p5()
                                            .px_3()
                                            .opacity(1.0 - ease_glide(fade))
                                            .text_size(typography::BODY)
                                            .text_color(if chosen {
                                                theme.accent_ink
                                            } else {
                                                theme.muted
                                            })
                                            .child(
                                                svg()
                                                    .path(row.icon.clone())
                                                    .size(px(16.0))
                                                    .text_color(theme.accent_ink),
                                            )
                                            .child(row.label.clone()),
                                    );
                                    continue;
                                }
                                let key = format!("starter:{idx}");
                                let hp = self.hover_p(&key, HOVER_CONTROL, cx);
                                let (alpha, shift) = mode
                                    .reveal(MotionCue::StarterRow, rows_age - mode.stagger(idx, 2));
                                list = list.child(
                                    div()
                                        .id(("starter", idx))
                                        .relative()
                                        .top(px(shift * mode.travel(6.0, 2.0)))
                                        .opacity(alpha)
                                        .role(gpui::Role::Button)
                                        .aria_label(row.label.clone())
                                        .when(keyboard_enabled, |el| el.tab_index(0))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .max_w_full()
                                        .h(px(33.0))
                                        .px_3()
                                        .gap_2p5()
                                        .rounded(radius::MD)
                                        .bg(hover_mix(theme.bg, theme.surface_2, hp))
                                        .focus_visible(|st| st.bg(theme.accent_soft))
                                        .active(|st| st.bg(theme.surface_2))
                                        .on_hover(cx.listener(
                                            move |this, hovered: &bool, _, cx| {
                                                this.set_hover(&key, *hovered, cx);
                                            },
                                        ))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if this.has_blocking_modal()
                                                || !this.composer_input.read(cx).value.is_empty()
                                            {
                                                return;
                                            }
                                            let Some(selected) =
                                                this.chat_start_suggestions.rows.get(idx)
                                            else {
                                                return;
                                            };
                                            this.composer_input.update(cx, |input, cx| {
                                                input.complete(&selected.prompt, cx);
                                                input.focus_handle.focus(window, cx);
                                            });
                                            // Keep only paint data for the short flight.
                                            this.chat_start_suggestions.begin_flight();
                                            this.starter_flight = this
                                                .settings
                                                .motion
                                                .animated()
                                                .then(|| (idx, Instant::now()));
                                            cx.notify();
                                        }))
                                        .child(
                                            svg()
                                                .path(row.icon.clone())
                                                .size(px(16.0))
                                                .flex_shrink_0()
                                                .text_color(hover_mix(
                                                    theme.accent_ink,
                                                    theme.fg,
                                                    hp,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(typography::BODY)
                                                .text_color(theme.fg)
                                                .child(row.label.clone()),
                                        )
                                        .child(
                                            svg()
                                                .path("icons/chevron-right.svg")
                                                .size(px(14.0))
                                                .text_color(theme.muted)
                                                .opacity(hp),
                                        ),
                                );
                            }
                            list
                        },
                    ),
            )
    }

    pub(super) fn response_markdown(
        &self,
        msg: &Message,
        content: &str,
        streaming: bool,
        reveal: Option<&super::animations::ReplyReveal>,
        cx: &mut Context<Self>,
    ) -> Div {
        let ent_for_copy = cx.entity().downgrade();
        let ent_for_save = ent_for_copy.clone();
        render_markdown(
            &msg.id,
            content,
            self.theme(),
            self.settings.language,
            msg_id_seed(&msg.id),
            streaming,
            streaming && self.stream_caret_on(),
            reveal,
            self.active_copied_key(),
            self.hovers.clone(),
            cx,
            move |key, code, cx| {
                if let Some(app) = ent_for_copy.upgrade() {
                    app.update(cx, |this, cx| this.mark_copied(key, code, cx));
                }
            },
            move |filename, code, cx| {
                if let Some(app) = ent_for_save.upgrade() {
                    app.update(cx, |this, cx| this.save_code_block(filename, code, cx));
                }
            },
        )
    }

    pub(super) fn render_tool_action(&self, msg: &Message, cx: &mut Context<Self>) -> AnyElement {
        let copy_key = format!("tool-copy-{}", msg.id);
        let full_key = format!("tool-full:{}", msg.id);
        render_tool_card(
            msg,
            self.theme(),
            self.settings.language,
            self.expanded_tools.contains(&msg.id),
            self.expanded_groups.contains(&full_key),
            self.active_copied_key() == Some(copy_key.as_str()),
            !self.has_blocking_modal(),
            self.hover_p(&format!("tool-card-{}", msg.id), HOVER_CARD, cx),
            self.hover_p(&copy_key, HOVER_ICON, cx),
            self.hover_p(&format!("tool-revert-{}", msg.id), HOVER_CONTROL, cx),
            if self.decor_live {
                self.pill_phase_s()
            } else {
                0.0
            },
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_message_row(
        &mut self,
        range: std::ops::Range<usize>,
        filtered: bool,
        active_idx: Option<usize>,
        split_index: Option<usize>,
        consecutive_agent: bool,
        new_exchange: bool,
        now_local: chrono::DateTime<chrono::Local>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let theme = self.theme();
        let mode = self.settings.motion;
        let keyboard_enabled = !self.has_blocking_modal();
        let Some(active_idx) = active_idx else {
            return Empty.into_any_element();
        };
        let run = self.active_generation();
        let active_copied = self.active_copied_key();
        let hovers = self.hovers.clone();
        let get_hover = |key: &str, dur: f32, cx: &mut Context<Self>| -> f32 {
            hovers.update(cx, |h, _| h.progress(key, dur))
        };

        // Borrow the active chat immutably with zero cloning of large
        // attachments/diffs. A stale virtualized row is empty, never a panic.
        let Some(active) = self.chats.get(active_idx) else {
            return Empty.into_any_element();
        };
        let chat_id = active.id.as_str();
        let compaction = active.compaction.as_ref();
        let msg_count = active.messages.len();

        let idx = range.end - 1;
        let Some(turn) = active.messages.get(range) else {
            return Empty.into_any_element();
        };
        let first = &turn[0];
        let msg = turn.last().unwrap();
        let msg_id = msg.id.as_str();
        let tools = !filtered && requests_tools(first);
        // Keep the identity stable when a tool result or continuation arrives.
        let mut list = div()
            .id(first.id.clone())
            .flex()
            .flex_col()
            .gap_6()
            .w_full();
        {
            let is_last = idx + 1 == msg_count;
            let is_compacted = split_index.is_some_and(|si| idx <= si);
            // Paint only: changing a row's geometry on every frame would disturb ListState's anchor.
            let (enter_alpha, enter_rest) = if mode.animated()
                && let Some(&stamp) = self.message_appeared_at.get(&first.id)
            {
                mode.reveal(MotionCue::Message, self.motion_age(stamp))
            } else {
                (1.0, 0.0)
            };
            let enter_p = 1.0 - (1.0 - enter_alpha) * mode.travel(0.70, 0.17);
            let copy_key = format!("msg-{msg_id}");
            let copied_now = active_copied == Some(copy_key.as_str());
            let row_collapsed = self.collapsed_messages.contains(first.id.as_str());
            let hover_timestamp = msg
                .created_at
                .or(first.created_at)
                .and_then(|ms| format_message_timestamp(ms, now_local));
            let jump_pulse = self
                .prompt_jump_highlight
                .as_ref()
                .filter(|(id, _)| id == first.id.as_str())
                .map_or(0.0, |(_, at)| {
                    1.0 - ease_glide(
                        mode.progress(MotionCue::PromptJumpPulse, self.motion_age(*at)),
                    )
                });

            match first.role {
                Role::User => {
                    let copy_msg_id = msg.id.clone();
                    let edit_id = msg.id.clone();
                    let collapse_id = first.id.clone();
                    let collapse_id_bar = first.id.clone();
                    let ck = copy_key.clone();

                    let row_key = format!("msg:{msg_id}:row");
                    let row_hp = get_hover(&row_key, HOVER_CONTROL, cx);
                    let collapsed_card_key = format!("msg:{msg_id}:collapsed");
                    let collapsed_card_hp = get_hover(&collapsed_card_key, HOVER_CONTROL, cx);
                    let bubble_border = hover_mix(
                        if theme.contrast {
                            theme.line_strong
                        } else {
                            theme.hairline()
                        },
                        theme.accent,
                        jump_pulse,
                    );
                    let bubble_bg =
                        hover_mix(theme.surface_2, theme.accent_soft, jump_pulse * 0.45);
                    if new_exchange {
                        list = list.child(
                            div()
                                .w_full()
                                .h(px(theme.border_width()))
                                .bg(with_alpha(theme.hairline(), 0.55)),
                        );
                    }
                    list = list.child(
                        div()
                            .id("msg-row-user")
                            .flex()
                            .justify_end()
                            .w_full()
                            .opacity(if is_compacted {
                                (0.56 + 0.38 * row_hp) * enter_p
                            } else {
                                enter_p
                            })
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                this.set_hover(&row_key, *hovered, cx);
                            }))
                            .child(
                                div()
                                    .max_w(px(620.0))
                                    .flex()
                                    .flex_col()
                                    .items_end()
                                    .child(if row_collapsed {
                                        let (preview, lines) =
                                            collapsed_message_summary(&msg.content, 84);
                                        let preview =
                                            if preview.is_empty() && !msg.attachments.is_empty() {
                                                msg.attachments
                                                    .iter()
                                                    .map(|a| a.name.as_str())
                                                    .collect::<Vec<_>>()
                                                    .join(", ")
                                            } else {
                                                preview
                                            };
                                        div()
                                            .id("user-msg-collapsed")
                                            .hint(text.expand_message(), cx)
                                            .role(gpui::Role::Button)
                                            .aria_expanded(false)
                                            .cursor_pointer()
                                            .rounded(radius::LG)
                                            .border(px(theme.border_width()))
                                            .border_color(bubble_border)
                                            .bg(hover_mix(
                                                theme.surface,
                                                theme.surface_2,
                                                collapsed_card_hp,
                                            ))
                                            .px_4()
                                            .py_2()
                                            .flex()
                                            .items_center()
                                            .gap_2p5()
                                            .max_w(px(620.0))
                                            .on_hover(cx.listener(
                                                move |this, hovered: &bool, _, cx| {
                                                    this.set_hover(
                                                        &collapsed_card_key,
                                                        *hovered,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                                window.prevent_default();
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.toggle_collapse_message(&collapse_id, cx);
                                            }))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(typography::MD)
                                                    .text_color(theme.muted)
                                                    .child(preview),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .font_family(FONT_MONO)
                                                    .text_size(typography::MICRO)
                                                    .text_color(with_alpha(theme.muted, 0.85))
                                                    .child(text.message_lines_count(lines)),
                                            )
                                            .child(
                                                svg()
                                                    .path("icons/chevron-down.svg")
                                                    .size(px(13.0))
                                                    .flex_shrink_0()
                                                    .text_color(hover_mix(
                                                        theme.muted,
                                                        theme.fg,
                                                        collapsed_card_hp,
                                                    )),
                                            )
                                            .into_any_element()
                                    } else {
                                        div()
                                            .rounded(radius::LG)
                                            .border(px(theme.border_width()))
                                            .border_color(bubble_border)
                                            .bg(bubble_bg)
                                            .px_4()
                                            .py_2p5()
                                            .shadow(theme.shadow_sm())
                                            .flex()
                                            .flex_col()
                                            .gap_2()
                                            .when(!msg.attachments.is_empty(), |el| {
                                                el.child(
                                                    div().flex().flex_wrap().gap_1p5().children(
                                                        msg.attachments.iter().map(|att| {
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap_1p5()
                                                                .px_2()
                                                                .py_1()
                                                                .rounded(radius::MD)
                                                                .when(theme.contrast, |el| {
                                                                    el.border(px(1.5))
                                                                        .border_color(theme.line)
                                                                })
                                                                .bg(theme.bg)
                                                                .child(
                                                                    div()
                                                                        .px_1()
                                                                        .py_0p5()
                                                                        .rounded(radius::XS)
                                                                        .bg(theme.accent_soft)
                                                                        .font_family(FONT_MONO)
                                                                        .text_size(
                                                                            typography::MICRO,
                                                                        )
                                                                        .font_weight(
                                                                            FontWeight::BOLD,
                                                                        )
                                                                        .text_color(
                                                                            theme.accent_ink,
                                                                        )
                                                                        .child(att.kind.clone()),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_size(typography::SM)
                                                                        .font_weight(
                                                                            FontWeight::SEMIBOLD,
                                                                        )
                                                                        .text_color(theme.fg)
                                                                        .child(att.name.clone()),
                                                                )
                                                        }),
                                                    ),
                                                )
                                            })
                                            .when(!msg.content.trim().is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .min_w_0()
                                                        .overflow_x_hidden()
                                                        .text_size(typography::BODY)
                                                        .line_height(typography::LEADING_RELAXED)
                                                        .text_color(theme.fg)
                                                        .child(msg.content.clone()),
                                                )
                                            })
                                            .into_any_element()
                                    })
                                    // User icon actions: Timestamp on hover + Copy + Edit + Collapse
                                    .child(
                                        div()
                                            .mt_1p5()
                                            .flex()
                                            .items_center()
                                            .gap_0p5()
                                            .when_some(hover_timestamp, |el, ts| {
                                                el.child(
                                                    div()
                                                        .pr_1p5()
                                                        .font_family(FONT_MONO)
                                                        .text_size(typography::CAPTION)
                                                        .text_color(theme.muted)
                                                        .opacity(row_hp)
                                                        .child(ts),
                                                )
                                            })
                                            .child(icon_action_btn(
                                                "copy-user",
                                                keyboard_enabled,
                                                if copied_now {
                                                    text.copied()
                                                } else {
                                                    text.copy()
                                                },
                                                if copied_now {
                                                    "icons/check.svg"
                                                } else {
                                                    "icons/copy.svg"
                                                },
                                                copied_now,
                                                get_hover(
                                                    &format!("msg:{msg_id}:copy-user"),
                                                    HOVER_ICON,
                                                    cx,
                                                ),
                                                theme,
                                                cx.listener({
                                                    let key = format!("msg:{msg_id}:copy-user");
                                                    move |this, hovered: &bool, _, cx| {
                                                        this.set_hover(&key, *hovered, cx)
                                                    }
                                                }),
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Some(content) = this
                                                        .active_chat()
                                                        .and_then(|c| {
                                                            c.messages
                                                                .iter()
                                                                .find(|m| m.id == copy_msg_id)
                                                        })
                                                        .map(|m| m.content.clone())
                                                    {
                                                        this.mark_copied(ck.clone(), content, cx);
                                                    }
                                                }),
                                                cx,
                                            ))
                                            .child(icon_action_btn(
                                                "edit-user",
                                                keyboard_enabled,
                                                text.edit(),
                                                "icons/edit.svg",
                                                false,
                                                get_hover(
                                                    &format!("msg:{msg_id}:edit-user"),
                                                    HOVER_ICON,
                                                    cx,
                                                ),
                                                theme,
                                                cx.listener({
                                                    let key = format!("msg:{msg_id}:edit-user");
                                                    move |this, hovered: &bool, _, cx| {
                                                        this.set_hover(&key, *hovered, cx)
                                                    }
                                                }),
                                                cx.listener(move |this, _, window, cx| {
                                                    this.begin_edit_message(edit_id.clone(), cx);
                                                    let fh = this
                                                        .composer_input
                                                        .read(cx)
                                                        .focus_handle
                                                        .clone();
                                                    fh.focus(window, cx);
                                                }),
                                                cx,
                                            ))
                                            .child(icon_action_btn(
                                                "collapse-user",
                                                keyboard_enabled,
                                                if row_collapsed {
                                                    text.expand_message()
                                                } else {
                                                    text.collapse_message()
                                                },
                                                if row_collapsed {
                                                    "icons/chevron-down.svg"
                                                } else {
                                                    "icons/chevron-up.svg"
                                                },
                                                row_collapsed,
                                                get_hover(
                                                    &format!("msg:{msg_id}:collapse-user"),
                                                    HOVER_ICON,
                                                    cx,
                                                ),
                                                theme,
                                                cx.listener({
                                                    let key = format!("msg:{msg_id}:collapse-user");
                                                    move |this, hovered: &bool, _, cx| {
                                                        this.set_hover(&key, *hovered, cx)
                                                    }
                                                }),
                                                cx.listener(move |this, _, _, cx| {
                                                    this.toggle_collapse_message(
                                                        &collapse_id_bar,
                                                        cx,
                                                    );
                                                }),
                                                cx,
                                            )),
                                    ),
                            ),
                    );
                }
                Role::Tool => {
                    list = list.child(self.render_tool_action(msg, cx));
                }
                Role::Assistant | Role::System => {
                    let is_streaming_here = run
                        .is_some_and(|r| !r.in_tools && r.assistant_id.as_deref() == Some(msg_id));
                    let reasoning = msg.thinking.as_deref().filter(|s| !s.trim().is_empty());
                    let history_only = tools && (msg.role == Role::Tool || requests_tools(msg));
                    let reveal = self
                        .reply_reveal
                        .as_ref()
                        .filter(|r| is_last && r.message == msg_id);
                    let visible = if history_only {
                        ""
                    } else {
                        reveal.map_or(msg.content.as_str(), |r| &msg.content[..r.visible])
                    };
                    let presenting = history_only || is_streaming_here || reveal.is_some();
                    let is_err = msg.error.unwrap_or(false);
                    let row_key = format!("msg:{msg_id}:row");
                    let row_hp = get_hover(&row_key, HOVER_CONTROL, cx);

                    // Smooth regeneration transitions: outgoing fades to 0.36, incoming
                    // replacement settles gently, aborted regen restores smoothly to 1.0.
                    let is_replacing_out =
                        run.is_some_and(|r| r.replace_id.as_deref() == Some(first.id.as_str()));
                    let outgoing_opacity = if let Some(r) = run.filter(|_| is_replacing_out) {
                        let p =
                            mode.progress(MotionCue::RegenFade, r.started.elapsed().as_secs_f32());
                        1.0 - 0.64 * ease_glide(p)
                    } else if let Some((_, at)) = self
                        .regen_restored
                        .as_ref()
                        .filter(|(id, _)| id == first.id.as_str())
                    {
                        let p = mode.progress(MotionCue::RegenFade, self.motion_age(*at));
                        0.36 + 0.64 * ease_glide(p)
                    } else {
                        1.0
                    };
                    let settle_pulse = self
                        .regen_settled
                        .as_ref()
                        .filter(|(id, _)| id == first.id.as_str())
                        .map_or(0.0, |(_, at)| {
                            1.0 - ease_glide(
                                mode.progress(MotionCue::RegenSettle, self.motion_age(*at)),
                            )
                        });
                    let row_opacity = (if is_compacted {
                        0.56 + 0.38 * row_hp
                    } else {
                        1.0
                    }) * outgoing_opacity
                        * (1.0 - 0.14 * settle_pulse);

                    if consecutive_agent && !is_replacing_out {
                        list = list.child(
                            div()
                                .pl_12()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .h(px(theme.border_width()))
                                        .bg(with_alpha(theme.hairline(), 0.75)),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(typography::MICRO)
                                        .text_color(with_alpha(theme.muted, 0.75))
                                        .child(text.continued_turn()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .h(px(theme.border_width()))
                                        .bg(with_alpha(theme.hairline(), 0.75)),
                                ),
                        );
                    }

                    let mut body = div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .pt_0p5()
                        .flex()
                        .flex_col()
                        .gap_3();

                    if is_replacing_out {
                        body = body.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .font_family(FONT_MONO)
                                .text_size(typography::CAPTION)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.accent_ink)
                                .child(
                                    svg()
                                        .path("icons/regenerate.svg")
                                        .size(px(11.5))
                                        .text_color(theme.accent_ink),
                                )
                                .child(text.regenerating_replacing()),
                        );
                    }

                    if row_collapsed && !presenting {
                        let (preview, lines) = collapsed_message_summary(&msg.content, 110);
                        let preview = if preview.is_empty() {
                            text.message_collapsed_label().to_owned()
                        } else {
                            preview
                        };
                        let collapse_id = first.id.clone();
                        let card_key = format!("msg:{msg_id}:asst-collapsed");
                        let card_hp = get_hover(&card_key, HOVER_CONTROL, cx);
                        body = body.child(
                            div()
                                .id("asst-msg-collapsed")
                                .hint(text.expand_message(), cx)
                                .role(gpui::Role::Button)
                                .aria_expanded(false)
                                .cursor_pointer()
                                .w_full()
                                .rounded(radius::MD)
                                .border(px(theme.border_width()))
                                .border_color(hover_mix(
                                    theme.hairline(),
                                    theme.border_strong(),
                                    card_hp,
                                ))
                                .bg(hover_mix(theme.surface, theme.surface_2, card_hp))
                                .px_3()
                                .py_2()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                    this.set_hover(&card_key, *hovered, cx);
                                }))
                                .on_mouse_down(MouseButton::Left, |_, window, _| {
                                    window.prevent_default();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_collapse_message(&collapse_id, cx);
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(typography::MD)
                                        .text_color(theme.muted)
                                        .child(preview),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .flex_shrink_0()
                                        .when_some(hover_timestamp.clone(), |el, ts| {
                                            el.child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(typography::MICRO)
                                                    .text_color(theme.muted)
                                                    .opacity(row_hp)
                                                    .child(ts),
                                            )
                                        })
                                        .child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(typography::MICRO)
                                                .text_color(with_alpha(theme.muted, 0.85))
                                                .child(text.message_lines_count(lines)),
                                        )
                                        .child(
                                            svg()
                                                .path("icons/chevron-down.svg")
                                                .size(px(13.0))
                                                .text_color(hover_mix(
                                                    theme.muted,
                                                    theme.fg,
                                                    card_hp,
                                                )),
                                        ),
                                ),
                        );
                    } else {
                        // Keep the live status and streamed text readable during a message entrance.
                        let expressive_decor = mode.expressive() && self.decor_live;
                        let waiting = is_streaming_here
                            && !is_err
                            && msg.interruption.is_none()
                            && (visible.is_empty()
                                || run.is_some_and(|r| r.phase == AgentPhase::Reasoning));
                        let separate_status = !tools && reasoning.is_none() && !waiting;
                        if let Some(run) = run.filter(|_| is_streaming_here && separate_status) {
                            let elapsed = run.started.elapsed().as_secs_f32();
                            let phase_age = self.pill_phase_s();
                            body = body.child(render_matrix_pill(
                                theme,
                                run.phase,
                                text.phase(run.phase),
                                phase_age,
                                if mode.animated() {
                                    elapsed
                                } else {
                                    elapsed.floor()
                                },
                                1.0,
                                expressive_decor,
                            ));
                        } else if separate_status
                            && let Some((done_id, done_at, final_elapsed)) = &self.done_pill_state
                            && done_id == msg_id
                        {
                            let age = done_at.elapsed().as_secs_f32();
                            if age < 0.85 {
                                let animated = expressive_decor && self.motion_age(*done_at) < 0.85;
                                let fade = if animated {
                                    (1.0 - (age - 0.60) / 0.25).clamp(0.0, 1.0)
                                } else {
                                    1.0
                                };
                                body = body.child(render_matrix_pill(
                                    theme,
                                    AgentPhase::Done,
                                    text.phase(AgentPhase::Done),
                                    if animated { age } else { 1.0 },
                                    *final_elapsed,
                                    fade,
                                    false,
                                ));
                            }
                        }

                        if tools || waiting || reasoning.is_some() {
                            let live = run.filter(|r| {
                                if tools {
                                    is_last && r.assistant_id.is_some()
                                } else {
                                    waiting
                                        && (reasoning.is_none() || r.phase != AgentPhase::Writing)
                                }
                            });
                            body = body.child(self.render_thought_line(turn, tools, live, cx));
                        }

                        // Body content or `.error-callout`
                        if !visible.is_empty() {
                            if is_err {
                                let error =
                                    msg.notice.as_ref().filter(|_| msg.interruption.is_none());
                                let error = error.map_or_else(
                                    || msg.content.clone(),
                                    |notice| notice.render(text).into_owned(),
                                );
                                body = body.child(
                                    div()
                                        .relative()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .rounded(radius::MD)
                                        .when(theme.contrast, |el| {
                                            el.border(px(1.5)).border_color(theme.line_strong)
                                        })
                                        .bg(theme.accent_soft)
                                        .pl_4()
                                        .pr_4()
                                        .py_3()
                                        .text_size(typography::MD)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.fg)
                                        .child(
                                            div()
                                                .absolute()
                                                .left(px(6.0))
                                                .top(px(7.0))
                                                .bottom(px(7.0))
                                                .w(px(3.5))
                                                .rounded_full()
                                                .bg(theme.violet),
                                        )
                                        .child(error),
                                );
                            } else {
                                body = body.child(self.response_markdown(
                                    msg,
                                    visible,
                                    is_streaming_here,
                                    reveal,
                                    cx,
                                ));
                            }
                        }

                        // Inline `.response-suggestion` callout
                        if !presenting
                            && is_last
                            && let Some(sug) = msg.suggestion.clone()
                        {
                            let abl_model = self.env.effective_abl_model(&self.settings);
                            let formatted = text.format_response_suggestion(&sug, Some(abl_model));
                            let kind = sug.kind;
                            let sug_for_modal = sug.clone();
                            let mid_for_modal = msg_id.to_owned();
                            let mid_for_dismiss = msg_id.to_owned();

                            let sug_primary_key = format!("msg:{msg_id}:sug-primary");
                            let sug_once_key = format!("msg:{msg_id}:sug-once");
                            let sug_dismiss_key = format!("msg:{msg_id}:sug-dismiss");
                            let sug_primary_hp = get_hover(&sug_primary_key, HOVER_CONTROL, cx);
                            let sug_once_hp = get_hover(&sug_once_key, HOVER_CONTROL, cx);
                            let sug_dismiss_hp = get_hover(&sug_dismiss_key, HOVER_ICON, cx);
                            body = body.child(
                                div()
                                    .relative()
                                    .overflow_hidden()
                                    .rounded(radius::MD)
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(theme.line_strong)
                                    })
                                    .bg(theme.surface)
                                    .shadow(theme.shadow_sm())
                                    .pl_4()
                                    .pr_4()
                                    .py_2p5()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        div()
                                            .absolute()
                                            .left(px(5.5))
                                            .top(px(7.0))
                                            .bottom(px(7.0))
                                            .w(px(3.5))
                                            .rounded_full()
                                            .bg(theme.fg),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_start()
                                            .gap_2p5()
                                            .child(
                                                div()
                                                    .mt_0p5()
                                                    .flex()
                                                    .size(px(28.0))
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(radius::SM)
                                                    .bg(theme.fg)
                                                    .child(
                                                        svg()
                                                            .path("icons/bolt.svg")
                                                            .size(px(14.0))
                                                            .text_color(theme.bg),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_size(typography::SM)
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(theme.fg)
                                                            .child(formatted.title),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(typography::SM)
                                                            .text_color(theme.muted)
                                                            .child(formatted.description),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .flex_shrink_0()
                                            .child(
                                                div()
                                                    .id("sug-primary")
                                                    .cursor_pointer()
                                                    .px_2p5()
                                                    .py_1()
                                                    .rounded(radius::SM)
                                                    .when(theme.contrast, |el| {
                                                        el.border(px(1.5))
                                                            .border_color(theme.violet)
                                                    })
                                                    .shadow(mix_shadows(
                                                        &theme.shadow_cta(),
                                                        &theme.shadow_cta_hover(),
                                                        sug_primary_hp,
                                                    ))
                                                    .text_size(typography::CAPTION)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.on_accent)
                                                    .bg(hover_mix(
                                                        theme.accent,
                                                        theme.accent_hover,
                                                        sug_primary_hp,
                                                    ))
                                                    .on_hover(cx.listener({
                                                        let key = sug_primary_key.clone();
                                                        move |this, hovered: &bool, _, cx| {
                                                            this.set_hover(&key, *hovered, cx)
                                                        }
                                                    }))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.suggestion_modal = Some((
                                                                mid_for_modal.clone(),
                                                                sug_for_modal.clone(),
                                                            ));
                                                            this.popover_opened_at =
                                                                std::time::Instant::now();
                                                            this.begin_modal_open(
                                                                super::app::ModalKind::Suggestion,
                                                            );
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .child(formatted.primary_label),
                                            )
                                            .child(
                                                div()
                                                    .id("sug-once")
                                                    .cursor_pointer()
                                                    .px_2p5()
                                                    .py_1()
                                                    .rounded(radius::SM)
                                                    .when(theme.contrast, |el| {
                                                        el.border(px(1.5)).border_color(hover_mix(
                                                            theme.line_strong,
                                                            theme.accent,
                                                            sug_once_hp,
                                                        ))
                                                    })
                                                    .bg(hover_mix(
                                                        theme.bg,
                                                        theme.surface_2,
                                                        sug_once_hp,
                                                    ))
                                                    .text_size(typography::CAPTION)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.fg)
                                                    .on_hover(cx.listener({
                                                        let key = sug_once_key.clone();
                                                        move |this, hovered: &bool, _, cx| {
                                                            this.set_hover(&key, *hovered, cx)
                                                        }
                                                    }))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.apply_suggestion(kind, false, cx);
                                                        }),
                                                    )
                                                    .child(formatted.once_label),
                                            )
                                            .child(
                                                div()
                                                    .id("sug-dismiss")
                                                    .cursor_pointer()
                                                    .flex()
                                                    .size(px(24.0))
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(radius::SM)
                                                    .bg(hover_mix(
                                                        gpui::rgba(0x00000000),
                                                        theme.surface_2,
                                                        sug_dismiss_hp,
                                                    ))
                                                    .on_hover(cx.listener({
                                                        let key = sug_dismiss_key.clone();
                                                        move |this, hovered: &bool, _, cx| {
                                                            this.set_hover(&key, *hovered, cx)
                                                        }
                                                    }))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.dismiss_response_suggestion(
                                                                &mid_for_dismiss,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                    .child(
                                                        svg()
                                                            .path("icons/close.svg")
                                                            .size(px(13.0))
                                                            .text_color(theme.muted),
                                                    ),
                                            ),
                                    ),
                            );
                        }

                        // Action bar + monospace meta
                        if let Some(reason) = &msg.interruption {
                            let reason = msg.notice.as_ref().map_or_else(
                                || reason.clone(),
                                |notice| notice.render(text).into_owned(),
                            );
                            body = body.child(
                                div()
                                    .text_size(typography::MD)
                                    .text_color(theme.muted)
                                    .child(reason),
                            );
                        }
                        if !history_only
                            && (is_err || msg.interruption.is_some())
                            && is_last
                            && run.is_none()
                            && !is_compacted
                        {
                            body = body.child(
                                div()
                                    .flex()
                                    .gap_3()
                                    .text_size(typography::MD)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.accent_ink)
                                    .child(
                                        div()
                                            .id("retry-answer")
                                            .when(keyboard_enabled, |el| el.tab_index(0))
                                            .role(gpui::Role::Button)
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(radius::SM)
                                            .cursor_pointer()
                                            .focus_visible(|s| {
                                                if theme.contrast {
                                                    s.border(px(1.5)).border_color(theme.accent)
                                                } else {
                                                    s.bg(theme.accent_soft)
                                                }
                                            })
                                            .child(text.retry_answer())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.regenerate_last(
                                                    CompletionOverrides::default(),
                                                    cx,
                                                )
                                            })),
                                    )
                                    .when(msg.interruption.is_some(), |row| {
                                        row.child(
                                            div()
                                                .id("continue-answer")
                                                .when(keyboard_enabled, |el| el.tab_index(0))
                                                .role(gpui::Role::Button)
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(radius::SM)
                                                .cursor_pointer()
                                                .focus_visible(|s| {
                                                    if theme.contrast {
                                                        s.border(px(1.5)).border_color(theme.accent)
                                                    } else {
                                                        s.bg(theme.accent_soft)
                                                    }
                                                })
                                                .child(text.continue_answer())
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.continue_answer(cx)
                                                })),
                                        )
                                    }),
                            );
                        }
                        if !presenting {
                            let mut meta_parts = Vec::new();
                            if let Some(m) = &msg.model {
                                meta_parts.push(m.clone());
                            }
                            if let Some(u) = &msg.usage
                                && let Some(ct) = u.completion_tokens.or(u.total_tokens)
                            {
                                meta_parts.push(format!(
                                    "{ct} {}",
                                    term!(text, "message.tokens_short", "tok")
                                ));
                            }
                            if let Some(tps) = msg.tokens_per_second
                                && tps > 0.0
                            {
                                meta_parts.push(format!(
                                    "{tps:.1} {}",
                                    term!(text, "message.token_rate", "tok/s")
                                ));
                            }
                            let ck = copy_key.clone();
                            let copy_msg_id = msg.id.clone();
                            let collapse_id_asst = first.id.clone();
                            body = body.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_0p5()
                                            .child(icon_action_btn(
                                                "copy-asst",
                                                keyboard_enabled,
                                                if copied_now {
                                                    text.copied()
                                                } else {
                                                    text.copy()
                                                },
                                                if copied_now {
                                                    "icons/check.svg"
                                                } else {
                                                    "icons/copy.svg"
                                                },
                                                copied_now,
                                                get_hover(
                                                    &format!("msg:{msg_id}:copy-asst"),
                                                    HOVER_ICON,
                                                    cx,
                                                ),
                                                theme,
                                                cx.listener({
                                                    let key = format!("msg:{msg_id}:copy-asst");
                                                    move |this, hovered: &bool, _, cx| {
                                                        this.set_hover(&key, *hovered, cx)
                                                    }
                                                }),
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Some(content) = this
                                                        .active_chat()
                                                        .and_then(|c| {
                                                            c.messages
                                                                .iter()
                                                                .find(|m| m.id == copy_msg_id)
                                                        })
                                                        .map(|m| m.content.clone())
                                                    {
                                                        this.mark_copied(ck.clone(), content, cx);
                                                    }
                                                }),
                                                cx,
                                            ))
                                            .when(
                                                is_last
                                                    && !is_compacted
                                                    && !is_err
                                                    && msg.interruption.is_none()
                                                    && run.is_none(),
                                                |el| {
                                                    el.child(icon_action_btn(
                                                        "regen-asst",
                                                        keyboard_enabled,
                                                        text.regenerate(),
                                                        "icons/regenerate.svg",
                                                        false,
                                                        get_hover(
                                                            &format!("msg:{msg_id}:regen"),
                                                            HOVER_ICON,
                                                            cx,
                                                        ),
                                                        theme,
                                                        cx.listener({
                                                            let key = format!("msg:{msg_id}:regen");
                                                            move |this, hovered: &bool, _, cx| {
                                                                this.set_hover(&key, *hovered, cx)
                                                            }
                                                        }),
                                                        cx.listener(|this, _, _, cx| {
                                                            this.regenerate_last(
                                                                CompletionOverrides::default(),
                                                                cx,
                                                            );
                                                        }),
                                                        cx,
                                                    ))
                                                },
                                            )
                                            .child(icon_action_btn(
                                                "collapse-asst",
                                                keyboard_enabled,
                                                text.collapse_message(),
                                                "icons/chevron-up.svg",
                                                false,
                                                get_hover(
                                                    &format!("msg:{msg_id}:collapse-asst"),
                                                    HOVER_ICON,
                                                    cx,
                                                ),
                                                theme,
                                                cx.listener({
                                                    let key = format!("msg:{msg_id}:collapse-asst");
                                                    move |this, hovered: &bool, _, cx| {
                                                        this.set_hover(&key, *hovered, cx)
                                                    }
                                                }),
                                                cx.listener(move |this, _, _, cx| {
                                                    this.toggle_collapse_message(
                                                        &collapse_id_asst,
                                                        cx,
                                                    );
                                                }),
                                                cx,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .when_some(hover_timestamp.clone(), |el, ts| {
                                                let label = if meta_parts.is_empty() {
                                                    ts
                                                } else {
                                                    format!("{ts} ·")
                                                };
                                                el.child(
                                                    div()
                                                        .font_family(FONT_MONO)
                                                        .text_size(typography::CAPTION)
                                                        .text_color(theme.muted)
                                                        .opacity(row_hp)
                                                        .child(label),
                                                )
                                            })
                                            .when(!meta_parts.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .font_family(FONT_MONO)
                                                        .text_size(typography::CAPTION)
                                                        .text_color(theme.muted)
                                                        .child(meta_parts.join(" · ")),
                                                )
                                            }),
                                    ),
                            );
                        }
                        // Top-right quick collapse affordance on long responses (hover-revealed)
                        if !presenting && !is_replacing_out && msg.content.len() > 160 {
                            let collapse_top_id = first.id.clone();
                            let top_col_key = format!("msg:{msg_id}:collapse-top");
                            let top_col_hp = get_hover(&top_col_key, HOVER_ICON, cx);
                            body = body.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .right_0()
                                    .opacity(row_hp.max(top_col_hp))
                                    .child(icon_action_btn(
                                        "collapse-asst-top",
                                        keyboard_enabled,
                                        text.collapse_message(),
                                        "icons/chevron-up.svg",
                                        false,
                                        top_col_hp,
                                        theme,
                                        cx.listener(move |this, hovered: &bool, _, cx| {
                                            this.set_hover(&top_col_key, *hovered, cx)
                                        }),
                                        cx.listener(move |this, _, _, cx| {
                                            this.toggle_collapse_message(&collapse_top_id, cx);
                                        }),
                                        cx,
                                    )),
                            );
                        }
                    }

                    // Row with real Utter avatar on the left (`size-8 rounded-ui-lg`)
                    let settle_shift = mode.travel(4.0, 2.0) * settle_pulse;
                    list = list.child(
                        div()
                            .id("msg-row-asst")
                            .relative()
                            .top(px(settle_shift))
                            .flex()
                            .items_start()
                            .gap_4()
                            .w_full()
                            .opacity(row_opacity)
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                this.set_hover(&row_key, *hovered, cx);
                            }))
                            .child(
                                div()
                                    .mt_0p5()
                                    .size(px(32.0))
                                    .flex_shrink_0()
                                    .opacity(enter_p)
                                    .rounded(radius::MD)
                                    .when(theme.contrast || settle_pulse > 0.02, |el| {
                                        el.border(px(1.5)).border_color(hover_mix(
                                            theme.violet_60().into(),
                                            theme.accent,
                                            settle_pulse,
                                        ))
                                    })
                                    .bg(theme.accent)
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path("utter-swirl.svg")
                                            .size_full()
                                            .text_color(theme.on_accent)
                                            .when(mode.expressive() && enter_rest > 0.0, |el| {
                                                let scale = 1.0 - enter_rest * 0.12;
                                                el.with_transformation(Transformation::scale(size(
                                                    scale, scale,
                                                )))
                                            }),
                                    ),
                            )
                            .child(body),
                    );
                }
            }

            // Compaction divider rendered right at the compaction split point
            if split_index == Some(idx)
                && let Some(comp) = compaction
            {
                let expanded = self.expanded_compaction.contains(chat_id);
                let cid = chat_id.to_owned();
                let comp_tgl_key = format!("comp:{chat_id}:toggle");
                let comp_tgl_hp = get_hover(&comp_tgl_key, HOVER_CONTROL, cx);
                list = list.child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .items_center()
                        .w_full()
                        .my_1()
                        // Dashed horizontal divider rule behind card (`.compaction-divider::before`)
                        .when(theme.contrast, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .top(px(19.0))
                                    .child(render_dashed_rule(theme.line_strong)),
                            )
                        })
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .max_w(px(544.0))
                                .rounded(radius::MD)
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5)).border_color(theme.line_strong)
                                })
                                .bg(theme.surface)
                                .shadow(theme.shadow_sm())
                                .overflow_hidden()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .px_3()
                                        .py_2()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1p5()
                                                        .px_2()
                                                        .py_0p5()
                                                        .rounded(radius::SM)
                                                        .when(theme.contrast, |el| {
                                                            el.border(px(1.5)).border_color(
                                                                theme.accent_soft_border(),
                                                            )
                                                        })
                                                        .bg(theme.accent_soft)
                                                        .font_family(FONT_MONO)
                                                        .text_size(typography::CAPTION)
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(theme.accent_ink)
                                                        .child(
                                                            svg()
                                                                .path("icons/compact.svg")
                                                                .size(px(11.0))
                                                                .text_color(theme.accent_ink),
                                                        )
                                                        .child(
                                                            text.compacted_saved(comp.saved_tokens),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(typography::SM)
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(theme.fg)
                                                        .child(text.compacted_title()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id("toggle-compaction-summary")
                                                .when(keyboard_enabled, |el| el.tab_index(0))
                                                .role(gpui::Role::Button)
                                                .aria_expanded(expanded)
                                                .cursor_pointer()
                                                .min_h(px(24.0))
                                                .flex()
                                                .items_center()
                                                .px_2()
                                                .py_1()
                                                .rounded(radius::SM)
                                                .when(theme.contrast, |el| {
                                                    el.border(px(1.5)).border_color(hover_mix(
                                                        theme.line,
                                                        theme.accent,
                                                        comp_tgl_hp,
                                                    ))
                                                })
                                                .bg(hover_mix(
                                                    theme.bg,
                                                    theme.surface_2,
                                                    comp_tgl_hp,
                                                ))
                                                .text_size(typography::CAPTION)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.fg)
                                                .active(|s| s.bg(theme.surface_2))
                                                .focus_visible(|s| {
                                                    if theme.contrast {
                                                        s.border_color(theme.accent)
                                                    } else {
                                                        s.bg(theme.accent_soft)
                                                    }
                                                })
                                                .on_hover(cx.listener({
                                                    let key = comp_tgl_key.clone();
                                                    move |this, hovered: &bool, _, cx| {
                                                        this.set_hover(&key, *hovered, cx)
                                                    }
                                                }))
                                                .on_mouse_down(MouseButton::Left, |_, window, _| {
                                                    window.prevent_default();
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if !this.expanded_compaction.remove(&cid) {
                                                        this.expanded_compaction
                                                            .insert(cid.clone());
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(if expanded {
                                                    text.compacted_hide_summary()
                                                } else {
                                                    text.compacted_view_summary()
                                                }),
                                        ),
                                )
                                .when(expanded, |el| {
                                    el.child(
                                        div()
                                            .when(theme.contrast, |el| {
                                                el.border_t(px(1.5)).border_color(theme.line)
                                            })
                                            .bg(theme.compaction_body_bg())
                                            .px_4()
                                            .py_2p5()
                                            .text_size(typography::SM)
                                            .line_height(typography::LEADING_NORMAL)
                                            .text_color(theme.fg)
                                            .child(comp.summary.clone()),
                                    )
                                }),
                        ),
                );
            }
        }

        list.into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn icon_action_btn(
    id: impl Into<ElementId>,
    keyboard_enabled: bool,
    label: &'static str,
    icon_path: &'static str,
    accented: bool,
    hp: f32,
    theme: crate::theme::UtterTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &Context<UtterApp>,
) -> impl IntoElement {
    let border_alpha = 0.5 + 0.5 * theme.contrast_factor.clamp(0.0, 1.0);
    div()
        .id(id)
        .hint(label, cx)
        .when(keyboard_enabled, |el| el.tab_index(0))
        .role(gpui::Role::Button)
        .cursor_pointer()
        .flex()
        .size(px(28.0))
        .items_center()
        .justify_center()
        .rounded(radius::SM)
        .border(px(theme.border_width()))
        .border_color(hover_mix(
            gpui::rgba(0x00000000),
            theme.border_strong(),
            hp * border_alpha,
        ))
        .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp))
        .active(|s| s.bg(theme.accent_soft))
        .focus_visible(|s| {
            if theme.contrast {
                s.border_color(theme.accent)
            } else {
                s.bg(theme.accent_soft)
            }
        })
        .on_hover(on_hover)
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(on_click)
        .child(svg().path(icon_path).size(px(15.0)).text_color(hover_mix(
            if accented {
                theme.accent_ink
            } else {
                theme.muted
            },
            if accented { theme.accent_ink } else { theme.fg },
            hp,
        )))
}

/// Stable non-zero markdown seed derived from `msg.id` so code-block copy keys
/// and hover IDs never shift when filtering or editing earlier messages.
fn msg_id_seed(id: &str) -> usize {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in id.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    (((h >> 16) as usize) & 0x00ff_ffff).max(1)
}

/// Collapsible harness tool card: header (name, args, status, copy, optional revert), body (diff/output).
#[allow(clippy::too_many_arguments)]
fn render_tool_card(
    msg: &crate::models::Message,
    theme: UtterTheme,
    text: Language,
    expanded: bool,
    show_full: bool,
    copied_now: bool,
    keyboard_enabled: bool,
    card_hp: f32,
    copy_hp: f32,
    revert_hp: f32,
    age: f32,
    cx: &mut Context<UtterApp>,
) -> AnyElement {
    let cancellation = msg
        .notice
        .as_ref()
        .filter(|notice| matches!(notice, Notice::ToolCancelled))
        .map(|notice| notice.render(text));
    let fallback;
    let info = if let Some(info) = &msg.tool_info {
        info
    } else {
        fallback = crate::models::ToolInfo {
            name: term!(text, "harness.tool.unknown", "tool").into(),
            args: String::new(),
            running: false,
            is_error: msg.error.unwrap_or(false),
            summary: None,
            diff: None,
            duration_ms: None,
            target_path: None,
            backup_path: None,
            post_write_hash: None,
            restored: false,
        };
        &fallback
    };
    let card_key = format!("tool-card-{}", msg.id);
    let copy_key = format!("tool-copy-{}", msg.id);
    let revert_key = format!("tool-revert-{}", msg.id);
    let msg_id_toggle = msg.id.clone();
    let msg_id_revert = msg.id.clone();

    let ink = if info.is_error || info.running {
        theme.accent_ink
    } else {
        hover_mix(theme.muted, theme.fg, card_hp)
    };
    let args = match info.name.as_str() {
        "read_file" | "list_dir" | "edit" | "write_file" => info
            .args
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(&info.args),
        _ => &info.args,
    };
    let label = if info.is_error {
        format!("{} {args}", info.name)
    } else {
        text.activity_label(&info.name, args, info.running)
    };
    let duration_label = info.duration_ms.map(|ms| {
        if ms < 1000 {
            format!("{ms} ms")
        } else {
            format!("{:.1} s", ms as f64 / 1000.0)
        }
    });
    let summary = cancellation.as_deref().or(info.summary.as_deref());
    let summary = match (summary, duration_label.as_deref()) {
        (Some(s), Some(d)) => Some(format!("{s} · {d}")),
        (Some(s), None) => Some(s.to_string()),
        (None, Some(d)) => Some(d.to_string()),
        (None, None) => None,
    };

    let copy_payload = info
        .diff
        .as_deref()
        .filter(|d| !d.trim().is_empty())
        .unwrap_or(&msg.content);
    let has_copy = expanded && !info.running && !copy_payload.trim().is_empty();
    let has_revert = info.backup_path.is_some() && !info.running && !info.is_error;

    let expandable = !info.running
        && (info.diff.is_some() || !msg.content.trim().is_empty() || summary.is_some());
    let disclosure = div()
        .id("tool-card-toggle")
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap_2()
        .min_h(px(26.0))
        .text_size(typography::MD)
        .text_color(ink)
        .child(
            svg()
                .path(action_icon(&info.name))
                .flex_none()
                .size(px(14.0))
                .text_color(ink)
                .when(info.running && age > 0.0, |el| {
                    let pulse = (age * 4.0).sin();
                    let scale = 1.0 + 0.10 * pulse;
                    el.opacity(0.8 + 0.2 * pulse)
                        .with_transformation(Transformation::scale(size(scale, scale)))
                }),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(label),
        )
        .when(info.is_error || info.running, |el| {
            el.child(
                div()
                    .flex_none()
                    .text_size(typography::CAPTION)
                    .child(if info.running {
                        text.harness_running()
                    } else {
                        text.harness_failed()
                    }),
            )
        })
        .when(expandable, |el| {
            el.cursor_pointer()
                .when(keyboard_enabled, |el| el.tab_index(0))
                .role(gpui::Role::Button)
                .aria_label(info.name.clone())
                .aria_expanded(expanded)
                .rounded(radius::XS)
                .active(|s| s.bg(theme.surface_2))
                .focus_visible(|s| {
                    if theme.contrast {
                        s.border(px(1.5)).border_color(theme.accent)
                    } else {
                        s.bg(theme.accent_soft)
                    }
                })
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.expanded_tools.remove(&msg_id_toggle) {
                        this.expanded_tools.insert(msg_id_toggle.clone());
                        this.cancel_tail_glide();
                        this.messages_scroll.set_follow_mode(FollowMode::Normal);
                    }
                    cx.notify();
                }))
                .child(
                    svg()
                        .path(if expanded {
                            "icons/chevron-up.svg"
                        } else {
                            "icons/chevron-down.svg"
                        })
                        .size(px(13.0))
                        .flex_shrink_0()
                        .text_color(if expanded {
                            theme.accent_ink
                        } else {
                            hover_mix(theme.muted, theme.fg, card_hp)
                        }),
                )
        });
    let header = div()
        .flex()
        .items_center()
        .gap_2()
        .w_full()
        .child(disclosure)
        .when(has_revert, |el| {
            let restored = info.restored;
            el.child(
                div()
                    .id("tool-card-revert")
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_0p5()
                    .rounded(radius::XS)
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(if restored {
                            theme.line
                        } else {
                            hover_mix(theme.line_strong, theme.accent, revert_hp)
                        })
                    })
                    .bg(if restored {
                        theme.bg
                    } else {
                        hover_mix(theme.surface_2, theme.accent_soft, revert_hp)
                    })
                    .text_size(typography::CAPTION)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if restored {
                        theme.muted
                    } else {
                        hover_mix(theme.fg, theme.accent_ink, revert_hp)
                    })
                    .when(!restored, |b| {
                        b.cursor_pointer()
                            .when(keyboard_enabled, |el| el.tab_index(0))
                            .role(gpui::Role::Button)
                            .active(|s| s.bg(theme.surface_2))
                            .focus_visible(|s| {
                                if theme.contrast {
                                    s.border_color(theme.accent)
                                } else {
                                    s.bg(theme.accent_soft)
                                }
                            })
                            .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                                this.set_hover(&revert_key, *h, cx);
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.root_focus, cx);
                                this.restore_tool_backup(&msg_id_revert, cx);
                            }))
                    })
                    .child(
                        svg()
                            .path(if restored {
                                "icons/check.svg"
                            } else {
                                "icons/regenerate.svg"
                            })
                            .size(px(11.0))
                            .text_color(if restored {
                                theme.muted
                            } else {
                                hover_mix(theme.muted, theme.accent_ink, revert_hp)
                            }),
                    )
                    .child(if restored {
                        text.harness_restored().to_string()
                    } else {
                        text.harness_revert().to_string()
                    }),
            )
        })
        .when(has_copy, |el| {
            let ck = copy_key.clone();
            let hk = copy_key.clone();
            let copy_msg_id = msg.id.clone();
            el.child(
                div()
                    .id("tool-card-copy")
                    .when(keyboard_enabled, |el| el.tab_index(0))
                    .role(gpui::Role::Button)
                    .aria_label(if copied_now {
                        text.copied()
                    } else {
                        text.copy()
                    })
                    .flex_none()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.0))
                    .rounded(radius::SM)
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(hover_mix(
                            theme.line,
                            theme.line_strong,
                            copy_hp,
                        ))
                    })
                    .bg(if copied_now {
                        theme.accent_soft
                    } else {
                        hover_mix(gpui::rgba(0x00000000), theme.surface_2, copy_hp)
                    })
                    .active(|s| s.bg(theme.surface_2))
                    .focus_visible(|s| {
                        if theme.contrast {
                            s.border_color(theme.accent)
                        } else {
                            s.bg(theme.accent_soft).text_color(theme.accent_ink)
                        }
                    })
                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                        this.set_hover(&hk, *h, cx);
                    }))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(payload) = this
                            .active_chat()
                            .and_then(|c| c.messages.iter().find(|m| m.id == copy_msg_id))
                            .map(|m| {
                                m.tool_info
                                    .as_ref()
                                    .and_then(|i| i.diff.as_deref())
                                    .filter(|d| !d.trim().is_empty())
                                    .unwrap_or(&m.content)
                                    .to_owned()
                            })
                        {
                            this.mark_copied(ck.clone(), payload, cx);
                        }
                    }))
                    .child(
                        svg()
                            .path(if copied_now {
                                "icons/check.svg"
                            } else {
                                "icons/copy.svg"
                            })
                            .size(px(12.0))
                            .text_color(if copied_now {
                                theme.accent_ink
                            } else {
                                hover_mix(theme.muted, theme.fg, copy_hp)
                            }),
                    ),
            )
        });

    let mut card = div()
        .id("tool-card")
        .flex()
        .flex_col()
        .gap_1p5()
        .w_full()
        .rounded(radius::SM)
        .when(theme.contrast && expanded, |el| {
            el.p_2().border(px(1.5)).border_color(theme.line)
        })
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            this.set_hover(&card_key, *hovered, cx);
        }))
        .child(header)
        .when(expanded, |el| {
            el.child(
                div()
                    .text_size(typography::SM)
                    .text_color(theme.muted)
                    .child(format!("{} {}", info.name, info.args))
                    .when_some(summary, |el, s| el.child(div().child(s))),
            )
        });

    if expanded && let Some(diff) = info.diff.as_ref() {
        card = card.child(
            div()
                .id("tool-diff-scroll")
                .flex()
                .flex_col()
                .max_h(px(320.0))
                .overflow_y_scroll()
                .overflow_x_scroll()
                .rounded(radius::SM)
                .when(theme.contrast, |el| {
                    el.border(px(1.5)).border_color(theme.line)
                })
                .bg(theme.code_bg)
                .p_2()
                .font_family(FONT_MONO)
                .text_size(typography::CAPTION)
                .child(render_styled_diff_lines(diff, &theme, text, 400)),
        );
    }
    if expanded && (info.diff.is_none() || info.is_error) && !msg.content.trim().is_empty() {
        let display_content = cancellation.as_deref().unwrap_or(&msg.content);
        let full_key = format!("tool-full:{}", msg.id);
        let total_chars = display_content.chars().count();
        let is_truncated = total_chars > 4000;
        let preview: String = if is_truncated && !show_full {
            let head: String = display_content.chars().take(4000).collect();
            format!("{head}\n{}", text.truncated_more_chars(total_chars - 4000))
        } else {
            display_content.to_owned()
        };
        card = card.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .id("tool-output-scroll")
                        .max_h(px(320.0))
                        .overflow_y_scroll()
                        .overflow_x_scroll()
                        .rounded(radius::SM)
                        .when(theme.contrast, |el| {
                            el.border(px(1.5)).border_color(theme.line)
                        })
                        .bg(theme.code_bg)
                        .p_2()
                        .font_family(FONT_MONO)
                        .text_size(typography::CAPTION)
                        .text_color(if info.is_error {
                            theme.danger
                        } else {
                            theme.muted
                        })
                        .child(preview),
                )
                .when(is_truncated, |el| {
                    el.child(
                        div()
                            .id(SharedString::from(format!("tool-output-more-{}", msg.id)))
                            .cursor_pointer()
                            .self_start()
                            .px_1p5()
                            .py_0p5()
                            .rounded(radius::XS)
                            .text_size(typography::CAPTION)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.accent_ink)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.expanded_groups.remove(&full_key) {
                                    this.expanded_groups.insert(full_key.clone());
                                }
                                cx.notify();
                            }))
                            .child(if show_full {
                                text.show_less()
                            } else {
                                text.show_all()
                            }),
                    )
                }),
        );
    }

    card.into_any_element()
}

/// Renders colorized unified diff lines (shared by tool cards and the approval modal).
pub(crate) fn render_styled_diff_lines(
    diff: &str,
    theme: &crate::theme::UtterTheme,
    text: Language,
    max_lines: usize,
) -> AnyElement {
    let add_rgb = theme.diff_add();
    let del_rgb = theme.diff_del();
    let add_fg: Hsla = add_rgb.into();
    let del_fg: Hsla = del_rgb.into();
    let add_bg: Hsla = crate::theme::with_alpha(add_rgb, 0.11);
    let del_bg: Hsla = crate::theme::with_alpha(del_rgb, 0.11);
    let hunk_fg: Hsla = theme.accent_ink.into();
    let hunk_bg: Hsla = crate::theme::with_alpha(theme.accent, 0.09);

    let mut lines = Vec::new();
    let total = diff.lines().count();
    for line in diff.lines().take(max_lines) {
        if line.starts_with("+++ ") || line.starts_with("--- ") {
            lines.push(
                div()
                    .flex()
                    .w_full()
                    .px_1p5()
                    .whitespace_nowrap()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .child(line.to_string()),
            );
        } else if line.starts_with("@@") {
            lines.push(
                div()
                    .flex()
                    .w_full()
                    .px_1p5()
                    .py_0p5()
                    .whitespace_nowrap()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(hunk_bg)
                    .text_color(hunk_fg)
                    .child(line.to_string()),
            );
        } else if line.starts_with('+') {
            lines.push(
                div()
                    .flex()
                    .w_full()
                    .px_1p5()
                    .when(theme.contrast, |el| {
                        el.border_l(px(2.0)).border_color(add_fg)
                    })
                    .bg(add_bg)
                    .whitespace_nowrap()
                    .text_color(add_fg)
                    .child(line.to_string()),
            );
        } else if line.starts_with('-') {
            lines.push(
                div()
                    .flex()
                    .w_full()
                    .px_1p5()
                    .when(theme.contrast, |el| {
                        el.border_l(px(2.0)).border_color(del_fg)
                    })
                    .bg(del_bg)
                    .whitespace_nowrap()
                    .text_color(del_fg)
                    .child(line.to_string()),
            );
        } else {
            lines.push(
                div()
                    .flex()
                    .w_full()
                    .px_1p5()
                    .whitespace_nowrap()
                    .text_color(theme.muted)
                    .child(line.to_string()),
            );
        }
    }
    if total > max_lines {
        lines.push(
            div()
                .px_1p5()
                .pt_1()
                .text_color(theme.muted)
                .child(text.truncated_more_lines(total - max_lines)),
        );
    }
    // `min_w_full()` lets horizontal scroll backgrounds extend across the full
    // width of the longest diff line instead of clipping at the viewport edge.
    div()
        .flex()
        .flex_col()
        .min_w_full()
        .gap_0()
        .children(lines)
        .into_any_element()
}
