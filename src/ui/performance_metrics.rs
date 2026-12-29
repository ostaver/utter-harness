use crate::app_text::Language;
use crate::assets::FONT_MONO;
use crate::process_metrics::{ProcessMetrics, ProcessSampler};
use crate::theme::{UtterTheme, radius, typography};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::time::Duration;

/// The visible Settings pane owns both tasks. Unmounting drops the timer,
/// native counters, and latest snapshot; reopening always takes a new baseline.
pub(super) struct PerformancePane {
    view: Entity<MetricsView>,
    _worker: Task<()>,
    _listener: Task<()>,
}

impl PerformancePane {
    pub(super) fn new(theme: UtterTheme, language: Language, cx: &mut App) -> Self {
        let (send, receive) = flume::bounded(1);
        let executor = cx.background_executor().clone();
        let worker = executor.clone().spawn(async move {
            let mut sampler = ProcessSampler::new();
            while send.send_async(sampler.sample()).await.is_ok() {
                executor.timer(Duration::from_secs(1)).await;
            }
        });
        let view = cx.new(|_| MetricsView {
            theme,
            language,
            metrics: None,
        });
        let listener = view.update(cx, |_, cx| {
            cx.spawn(async move |this, cx| {
                while let Ok(metrics) = receive.recv_async().await {
                    if this
                        .update(cx, |this, cx| {
                            if this.metrics.as_ref() != Some(&metrics) {
                                this.metrics = Some(metrics);
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
        });
        Self {
            view,
            _worker: worker,
            _listener: listener,
        }
    }

    pub(super) fn element(
        &self,
        theme: UtterTheme,
        language: Language,
        cx: &mut App,
    ) -> AnyElement {
        self.view.update(cx, |view, _| {
            view.theme = theme;
            view.language = language;
        });
        self.view.clone().into_any_element()
    }
}

struct MetricsView {
    theme: UtterTheme,
    language: Language,
    metrics: Option<ProcessMetrics>,
}

impl Render for MetricsView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let text = self.language;
        let metrics = self.metrics.as_ref();
        let starting = metrics.is_none();
        let rate_warmup = metrics.is_none_or(|metrics| metrics.warming_up);
        let unavailable = |warming| {
            if warming {
                text.performance_sampling().into()
            } else {
                text.performance_unavailable().into()
            }
        };
        let cpu = metrics
            .and_then(|m| m.cpu_percent)
            .map_or_else(|| unavailable(rate_warmup), percent);
        let ram = metrics
            .and_then(|m| m.resident_bytes)
            .map_or_else(|| unavailable(starting), memory);
        let gpu = metrics
            .and_then(|m| m.gpu.engine_percent)
            .map_or_else(|| unavailable(cfg!(windows) && rate_warmup), percent);
        let dedicated = metrics
            .and_then(|m| m.gpu.dedicated_bytes)
            .map_or_else(|| unavailable(cfg!(windows) && starting), memory);
        let shared = metrics
            .and_then(|m| m.gpu.shared_bytes)
            .map_or_else(|| unavailable(cfg!(windows) && starting), memory);

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(radius::LG)
                    .bg(theme.card_bg)
                    .border(px(theme.border_width()))
                    .border_color(theme.hairline())
                    .child(metric(
                        theme,
                        text.performance_cpu(),
                        text.performance_cpu_desc(),
                        cpu,
                    ))
                    .child(divider(theme))
                    .child(metric(
                        theme,
                        text.performance_ram(),
                        if cfg!(windows) {
                            text.performance_ram_private_desc()
                        } else {
                            text.performance_ram_desc()
                        },
                        ram,
                    ))
                    .child(divider(theme))
                    .child(metric(
                        theme,
                        text.performance_gpu(),
                        text.performance_gpu_desc(),
                        gpu,
                    ))
                    .child(divider(theme))
                    .child(metric(
                        theme,
                        text.performance_gpu_dedicated(),
                        "",
                        dedicated,
                    ))
                    .child(divider(theme))
                    .child(metric(theme, text.performance_gpu_shared(), "", shared)),
            )
            .child(
                div()
                    .px_1()
                    .text_size(typography::SM)
                    .line_height(typography::LEADING_SNUG)
                    .text_color(theme.muted)
                    .child(text.performance_scope()),
            )
    }
}

fn metric(
    theme: UtterTheme,
    title: &'static str,
    detail: &'static str,
    value: SharedString,
) -> Div {
    div()
        .px_4()
        .py_3()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_size(typography::MD)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg)
                        .child(title),
                )
                .when(!detail.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(typography::SM)
                            .line_height(typography::LEADING_SNUG)
                            .text_color(theme.muted)
                            .child(detail),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .font_family(FONT_MONO)
                .text_size(typography::MD)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .child(value),
        )
}

fn divider(theme: UtterTheme) -> Div {
    div().h(px(theme.border_width())).bg(theme.hairline())
}

fn percent(value: f64) -> SharedString {
    if value > 0.0 && value < 0.1 {
        "<0.1%".into()
    } else {
        format!("{value:.1}%").into()
    }
}

fn memory(bytes: u64) -> SharedString {
    let (scale, unit) = match bytes {
        0..1024 => return format!("{bytes} B").into(),
        1024..1_048_576 => (1024.0, "KiB"),
        1_048_576..1_073_741_824 => (1_048_576.0, "MiB"),
        _ => (1_073_741_824.0, "GiB"),
    };
    format!("{:.1} {unit}", bytes as f64 / scale).into()
}
