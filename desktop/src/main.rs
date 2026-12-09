mod miner;

use gpui::{
    App, Bounds, ClickEvent, ClipboardItem, Context, Div, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, Render, TitlebarOptions, Window, WindowBounds, WindowOptions, div, prelude::*,
    px, rgb, size,
};
use miner::{Activity, Log, Managed, Paths, SessionMode, Snapshot};
use std::{path::PathBuf, time::Duration};

const BACKGROUND: u32 = 0x111518;
const PANEL: u32 = 0x191f23;
const EDGE: u32 = 0x30383d;
const TEXT: u32 = 0xf0f5f2;
const MUTED: u32 = 0xaab8b2;
const GREEN: u32 = 0xadf3cb;
const AMBER: u32 = 0xf2cc8a;

struct Dashboard {
    paths: Paths,
    address: String,
    focus: FocusHandle,
    select_address: bool,
    mode: SessionMode,
    managed: Option<Managed>,
    observed: Option<Result<bool, String>>,
    log: Log,
    engine_ready: bool,
    activity: Option<Activity>,
    message: Option<String>,
}

impl Dashboard {
    fn new(paths: Paths, cx: &mut Context<Self>) -> Self {
        let address = paths.address();
        let source = paths.clone();
        cx.spawn(async move |view, cx| {
            let background = cx.background_executor().clone();
            loop {
                let source = source.clone();
                let snapshot = background.spawn(async move { source.inspect() }).await;
                if view
                    .update(cx, |dashboard, cx| dashboard.update(snapshot, cx))
                    .is_err()
                {
                    break;
                }
                background.timer(Duration::from_secs(2)).await;
            }
        })
        .detach();
        Self {
            paths,
            address,
            focus: cx.focus_handle(),
            select_address: false,
            mode: SessionMode::default(),
            managed: None,
            observed: None,
            log: Log::default(),
            engine_ready: false,
            activity: None,
            message: None,
        }
    }

    fn update(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        if let Some(process) = &mut self.managed {
            if snapshot.started < process.started {
                return;
            }
            self.log = match process.activity {
                Activity::Benchmark => snapshot.benchmark,
                Activity::Pool(_) => snapshot.pool,
            };
            let outcome = match process.stopped() {
                Ok(Some(status)) => {
                    // The process may have written its final report after this snapshot.
                    self.log = self.paths.log(process.activity);
                    Some(if !status.success() {
                        "Quantus terminó con un error. Revisa la actividad."
                    } else if process.activity != Activity::Benchmark {
                        "Sesión finalizada."
                    } else if self.log.hashes.is_some_and(|hashes| hashes > 0) {
                        "Medición local finalizada."
                    } else {
                        "La GPU no reportó hashes completados. Revisa la actividad."
                    })
                }
                Ok(None) => process.pool_end_reason(self.log.accepted),
                Err(error) => {
                    self.message = Some(format!("No se pudo consultar Quantus. {error}"));
                    None
                }
            };
            if let Some(message) = outcome {
                match process.stop() {
                    Ok(()) => {
                        self.managed = None;
                        self.message = Some(message.into());
                    }
                    Err(error) => {
                        self.message = Some(format!("No se pudo detener Quantus. {error}"));
                    }
                }
            }
        } else if snapshot.benchmark.updated > snapshot.pool.updated {
            self.log = snapshot.benchmark;
            self.activity = Some(Activity::Benchmark);
        } else if snapshot.pool.updated.is_some() {
            self.log = snapshot.pool;
            self.activity = Some(Activity::Pool(self.mode));
        }
        self.engine_ready = snapshot.engine_ready;
        self.observed = Some(snapshot.processes.map(|processes| !processes.is_empty()));
        cx.notify();
    }

    fn is_running(&self) -> bool {
        self.managed.is_some() || matches!(self.observed, Some(Ok(true)))
    }

    fn can_benchmark(&self) -> bool {
        self.engine_ready && self.managed.is_none() && matches!(self.observed, Some(Ok(false)))
    }

    fn can_start(&self) -> bool {
        self.can_benchmark() && miner::valid_address(&self.address)
    }

    fn launch(&mut self, activity: Activity, cx: &mut Context<Self>) {
        match self.paths.launch(activity, &self.address) {
            Ok(process) => {
                self.managed = Some(process);
                self.activity = Some(activity);
                self.log = Log::default();
                self.message = None;
            }
            Err(error) => self.message = Some(error.to_string()),
        }
        cx.notify();
    }

    fn start(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.can_start() {
            self.launch(Activity::Pool(self.mode), cx);
        }
    }

    fn benchmark(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.can_benchmark() {
            self.launch(Activity::Benchmark, cx);
        }
    }

    fn stop(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(process) = &mut self.managed {
            match process.stop() {
                Ok(()) => {
                    self.managed = None;
                    self.message = Some("Sesión detenida.".into());
                }
                Err(error) => self.message = Some(format!("No se pudo detener el minero. {error}")),
            }
            cx.notify();
        }
    }

    fn replace_address(&mut self, candidate: &str) {
        let address = candidate.trim();
        if miner::valid_address(address) {
            self.address = address.to_owned();
            self.select_address = false;
            self.message = None;
        } else {
            self.message =
                Some("El portapapeles no contiene una dirección pública de Solana válida.".into());
        }
    }

    fn address_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let key = &event.keystroke;
        if key.modifiers.platform {
            match key.key.as_str() {
                "a" => self.select_address = true,
                "c" => cx.write_to_clipboard(ClipboardItem::new_string(self.address.clone())),
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.replace_address(&text);
                    }
                }
                _ => return,
            }
        } else if key.key == "backspace" || key.key == "delete" {
            if self.select_address {
                self.address.clear();
                self.select_address = false;
            } else {
                self.address.pop();
            }
        } else if let Some(text) = &key.key_char {
            if text
                .chars()
                .all(|character| character.is_ascii_alphanumeric())
            {
                if self.select_address {
                    self.address.clear();
                    self.select_address = false;
                }
                if self.address.len() + text.len() <= 44 {
                    self.address.push_str(text);
                }
            }
        } else {
            return;
        }
        cx.notify();
    }
}

fn format_rate(rate: f64) -> String {
    if rate >= 1_000_000.0 {
        format!("{:.2} MH/s", rate / 1_000_000.0)
    } else if rate >= 1_000.0 {
        format!("{:.2} kH/s", rate / 1_000.0)
    } else {
        format!("{rate:.2} H/s")
    }
}

fn label(text: &'static str) -> Div {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(MUTED))
        .child(text)
}

fn metric(name: &'static str, value: String, detail: &'static str) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .px_4()
        .py_3()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(EDGE))
        .rounded_lg()
        .child(label(name))
        .child(
            div()
                .text_size(px(23.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(MUTED))
                .child(detail),
        )
}

fn button(
    id: &'static str,
    text: &'static str,
    enabled: bool,
    primary: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(35.))
        .px_3()
        .rounded_md()
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(rgb(if primary && enabled { GREEN } else { 0x222a2e }))
        .text_color(rgb(if primary && enabled {
            0x11261c
        } else if enabled {
            TEXT
        } else {
            0x75827d
        }))
        .when(enabled, |element| {
            element
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(if primary { 0xc6fddd } else { 0x324047 })))
        })
        .child(text)
}

impl Render for Dashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = if let Some(process) = &self.managed {
            match process.activity {
                Activity::Benchmark => ("Midiendo en Metal", GREEN),
                Activity::Pool(_) => ("Minería en Metal", GREEN),
            }
        } else {
            match &self.observed {
                None => ("Comprobando estado", MUTED),
                Some(Ok(true)) => ("Sesión externa activa", GREEN),
                Some(Ok(false)) => ("Detenido", MUTED),
                Some(Err(_)) => ("Estado no disponible", AMBER),
            }
        };
        let running = self.is_running();
        let can_start = self.can_start();
        let can_stop = self.managed.is_some();
        let benchmark = self.activity == Some(Activity::Benchmark);
        let address_focused = self.focus.is_focused(window) && !running;
        let configured = if self.address.is_empty() {
            "Dirección pública SOL".to_owned()
        } else {
            self.address.clone()
        };
        let info = self
            .message
            .clone()
            .or_else(|| {
                self.observed
                    .as_ref()
                    .and_then(|value| value.as_ref().err())
                    .cloned()
            })
            .or_else(|| {
                (running && !can_stop).then(|| "Hay un minero activo fuera de esta ventana.".into())
            })
            .or_else(|| {
                (self.observed.is_some() && !self.engine_ready)
                    .then(|| "Instala el motor con scripts/setup-quantus.sh.".into())
            });
        let scope = match self.activity {
            Some(Activity::Benchmark) => "Benchmark local · 30 s",
            Some(Activity::Pool(_)) => "Sesión de unMineable",
            None => "",
        };
        let options = [
            ("first-share", SessionMode::FirstShare),
            ("five-minutes", SessionMode::FiveMinutes),
            ("thirty-minutes", SessionMode::ThirtyMinutes),
        ];
        div()
            .id("dashboard")
            .size_full()
            .overflow_y_scroll()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .px_7()
                    .py_6()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(31.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("Quantus Metal"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(rgb(MUTED))
                                            .child("Apple M1 Pro  /  Quantus QPoW  /  unMineable"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .border_1()
                                    .border_color(rgb(EDGE))
                                    .rounded_md()
                                    .px_3()
                                    .py_2()
                                    .child(div().size(px(7.)).rounded_full().bg(rgb(status.1)))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(status.1))
                                            .child(status.0),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(metric(
                                "Hashrate",
                                self.log.rate.map_or_else(|| "—".into(), format_rate),
                                "GPU con Metal",
                            ))
                            .when(benchmark, |row| {
                                row.child(metric(
                                    "Hashes",
                                    self.log
                                        .hashes
                                        .map_or_else(|| "—".into(), |hashes| hashes.to_string()),
                                    "Totales del benchmark",
                                ))
                            })
                            .when(!benchmark, |row| {
                                row.child(metric(
                                    "Aceptadas",
                                    self.log.accepted.to_string(),
                                    "Reportadas por el pool",
                                ))
                                .child(metric(
                                    "Rechazadas",
                                    self.log.rejected.to_string(),
                                    "Reportadas por el pool",
                                ))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_4()
                            .bg(rgb(PANEL))
                            .border_1()
                            .border_color(rgb(EDGE))
                            .rounded_lg()
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("Configuración"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(MUTED))
                                            .child(miner::ENDPOINT),
                                    ),
                            )
                            .child(label("Dirección de recepción en Solana"))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("sol-address")
                                            .track_focus(&self.focus)
                                            .on_key_down(cx.listener(Self::address_key))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                if !this.is_running() {
                                                    this.focus.focus(window, cx);
                                                    this.select_address = !this.address.is_empty();
                                                    cx.notify();
                                                }
                                            }))
                                            .min_w_0()
                                            .flex_1()
                                            .h(px(35.))
                                            .flex()
                                            .items_center()
                                            .px_3()
                                            .rounded_md()
                                            .border_1()
                                            .border_color(rgb(if address_focused {
                                                GREEN
                                            } else {
                                                EDGE
                                            }))
                                            .bg(rgb(if address_focused && self.select_address {
                                                0x283f34
                                            } else {
                                                BACKGROUND
                                            }))
                                            .text_color(rgb(if self.address.is_empty() {
                                                MUTED
                                            } else {
                                                TEXT
                                            }))
                                            .font_family("Menlo")
                                            .text_size(px(12.))
                                            .child(configured),
                                    )
                                    .child(button("paste", "Pegar", !running, false).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            if !this.is_running()
                                                && let Some(text) = cx
                                                    .read_from_clipboard()
                                                    .and_then(|item| item.text())
                                            {
                                                this.replace_address(&text);
                                                cx.notify();
                                            }
                                        }),
                                    ))
                                    .child(
                                        button("copy", "Copiar", !self.address.is_empty(), false)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if !this.address.is_empty() {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(
                                                            this.address.clone(),
                                                        ),
                                                    );
                                                }
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(div().flex().gap_2().children(options.into_iter().map(
                                        |(id, mode)| {
                                            button(id, mode.label(), !running, self.mode == mode)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if !this.is_running() {
                                                        this.mode = mode;
                                                        cx.notify();
                                                    }
                                                }))
                                        },
                                    )))
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .child(
                                                button("start", "Iniciar minería", can_start, true)
                                                    .on_click(cx.listener(Self::start)),
                                            )
                                            .child(
                                                button("stop", "Detener", can_stop, false)
                                                    .on_click(cx.listener(Self::stop)),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        button(
                                            "benchmark",
                                            "Benchmark local",
                                            self.can_benchmark(),
                                            false,
                                        )
                                        .on_click(cx.listener(Self::benchmark)),
                                    )
                                    .child(label("30 s · GPU Metal")),
                            )
                            .children(info.map(|message| {
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(MUTED))
                                    .child(message)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_4()
                            .bg(rgb(PANEL))
                            .border_1()
                            .border_color(rgb(EDGE))
                            .rounded_lg()
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("Actividad"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(MUTED))
                                            .child(scope),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .font_family("Menlo")
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED))
                                    .when(self.log.recent.is_empty(), |element| {
                                        element.child("Sin actividad registrada.")
                                    })
                                    .children(
                                        self.log
                                            .recent
                                            .iter()
                                            .cloned()
                                            .map(|line| div().child(line)),
                                    ),
                            ),
                    ),
            )
    }
}

fn main() {
    let default_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut args = std::env::args_os().skip(1).peekable();
    let status_only = args.next_if(|arg| arg == "--status").is_some();
    let paths = Paths::new(args.next().map_or(default_root, PathBuf::from));
    if status_only {
        let snapshot = paths.inspect();
        println!("Miner processes: {:?}", snapshot.processes);
        println!("Quantus engine installed: {}", snapshot.engine_ready);
        println!("Pool log: {:?}", snapshot.pool);
        println!("Benchmark log: {:?}", snapshot.benchmark);
        return;
    }
    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(810.), px(710.)), cx);
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Quantus Metal".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(520.))),
                ..Default::default()
            },
            |_, cx| cx.new(|cx| Dashboard::new(paths, cx)),
        )
        .expect("could not open the Quantus Metal window");
        cx.activate(true);
    });
}
