mod credit;
mod miner;

use credit::{Account, Balance};
use gpui::{
    App, Bounds, ClickEvent, ClipboardItem, Context, Div, FocusHandle, FontWeight, IntoElement,
    KeyBinding, KeyDownEvent, Menu, MenuItem, Render, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size,
};
use miner::{Activity, End, Log, Managed, Paths, Snapshot};
use std::{
    io,
    path::PathBuf,
    time::{Duration, Instant},
};

gpui::actions!(
    quantus,
    [Quit, Hide, HideOthers, ShowAll, Close, Minimize, Zoom]
);

fn install_menus(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-w", Close, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Close, cx| cx.quit());
    cx.on_action(|_: &Minimize, cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, _| window.minimize_window());
        }
    });
    cx.on_action(|_: &Zoom, cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, _| window.zoom_window());
        }
    });
    cx.set_menus([
        Menu::new("Quantus Metal").items([
            MenuItem::action("Ocultar Quantus Metal", Hide),
            MenuItem::action("Ocultar las demás", HideOthers),
            MenuItem::action("Mostrar todas", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Salir de Quantus Metal", Quit),
        ]),
        Menu::new("Ventana").items([
            MenuItem::action("Minimizar", Minimize),
            MenuItem::action("Ampliar", Zoom),
            MenuItem::separator(),
            MenuItem::action("Cerrar ventana", Close),
        ]),
    ]);
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
}

const BACKGROUND: u32 = 0x0e1217;
const PANEL: u32 = 0x181f27;
const EDGE: u32 = 0x2d3944;
const TEXT: u32 = 0xf0f5f2;
const MUTED: u32 = 0xa2b3c2;
const GREEN: u32 = 0x83edc0;
const AMBER: u32 = 0xf2cc8a;

struct Dashboard {
    paths: Paths,
    icon: std::sync::Arc<gpui::Image>,
    address: String,
    focus: FocusHandle,
    select_address: bool,
    managed: Option<Managed>,
    observed: Option<Result<bool, String>>,
    log: Log,
    engine_ready: bool,
    activity: Option<Activity>,
    message: Option<String>,
    balance: Option<Balance>,
    account: Option<Account>,
    checking_balance: bool,
    // Dropping the task cancels retries and prevents an old balance or
    // status from overwriting the next session's results.
    credit_check: Option<gpui::Task<()>>,
}

impl Dashboard {
    fn new(paths: Paths, cx: &mut Context<Self>) -> Self {
        cx.on_app_quit(|dashboard, _| {
            dashboard.credit_check = None;
            // Dropping Managed signals the monitor and joins it before exit.
            drop(dashboard.managed.take());
            std::future::ready(())
        })
        .detach();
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
            icon: std::sync::Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                include_bytes!("../assets/QuantusMetal.png").to_vec(),
            )),
            address,
            focus: cx.focus_handle(),
            select_address: false,
            managed: None,
            observed: None,
            log: Log::default(),
            engine_ready: false,
            activity: None,
            message: None,
            balance: None,
            account: None,
            checking_balance: false,
            credit_check: None,
        }
    }

    fn update(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        let observed = Some(snapshot.processes.map(|processes| !processes.is_empty()));
        let mut changed = self.managed.is_some()
            || self.engine_ready != snapshot.engine_ready
            || self.observed != observed;
        if let Some(process) = &mut self.managed {
            if snapshot.started < process.started {
                return;
            }
            let log = match process.activity {
                Activity::Benchmark => snapshot.benchmark,
                Activity::Pool => snapshot.pool,
            };
            changed |= self.log != log;
            self.log = log;
            if let Some(outcome) = process.ended() {
                self.finish(outcome, cx);
            }
        } else if snapshot.benchmark.updated > snapshot.pool.updated {
            changed |= self.log != snapshot.benchmark || self.activity != Some(Activity::Benchmark);
            self.log = snapshot.benchmark;
            self.activity = Some(Activity::Benchmark);
        } else if snapshot.pool.updated.is_some() {
            changed |= self.log != snapshot.pool || self.activity != Some(Activity::Pool);
            self.log = snapshot.pool;
            self.activity = Some(Activity::Pool);
        }
        self.engine_ready = snapshot.engine_ready;
        self.observed = observed;
        if changed {
            cx.notify();
        }
    }

    fn is_running(&self) -> bool {
        self.checking_balance || self.managed.is_some() || matches!(self.observed, Some(Ok(true)))
    }

    fn can_benchmark(&self) -> bool {
        self.engine_ready && !self.is_running() && matches!(self.observed, Some(Ok(false)))
    }

    fn can_start(&self) -> bool {
        self.can_benchmark() && miner::valid_address(&self.address)
    }

    fn launch(&mut self, activity: Activity, cx: &mut Context<Self>) {
        self.credit_check = None;
        match self.paths.launch(activity, &self.address) {
            Ok(process) => {
                self.managed = Some(process);
                self.activity = Some(activity);
                self.log = Log::default();
                self.message = None;
            }
            Err(error) => {
                self.account = None;
                self.message = Some(error.to_string());
            }
        }
        cx.notify();
    }

    fn start(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.can_start() {
            self.lookup_balance(true, cx);
        }
    }

    fn refresh_balance(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_running() && miner::valid_address(&self.address) {
            self.lookup_balance(false, cx);
        }
    }

    fn lookup_balance(&mut self, start_mining: bool, cx: &mut Context<Self>) {
        self.credit_check = None;
        let address = self.address.clone();
        self.checking_balance = true;
        self.message = Some("Consultando el saldo de minería en unMineable…".into());
        cx.spawn(async move |view, cx| {
            let background = cx.background_executor().clone();
            let result = background
                .spawn(async move { Account::lookup(&address) })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.checking_balance = false;
                match result {
                    Ok(account) => {
                        this.balance = Some(account.baseline);
                        if start_mining {
                            match this.paths.save_address(&this.address) {
                                Ok(()) => {
                                    this.account = Some(account);
                                    this.launch(Activity::Pool, cx);
                                }
                                Err(error) => {
                                    this.message =
                                        Some(format!("No se pudo guardar la dirección. {error}"));
                                }
                            }
                        } else {
                            this.message = Some("Saldo de minería actualizado.".into());
                        }
                    }
                    Err(error) => this.message = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn benchmark(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.can_benchmark() {
            self.launch(Activity::Benchmark, cx);
        }
    }

    fn stop(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(process) = &mut self.managed {
            let outcome = process.stop();
            self.finish(outcome, cx);
        }
    }

    fn finish(&mut self, outcome: io::Result<End>, cx: &mut Context<Self>) {
        let Some(process) = self.managed.take() else {
            return;
        };
        self.log = self.paths.log(process.activity);
        self.message = Some(match outcome {
            Ok(End::Exited(status)) if !status.success() => {
                "Quantus terminó con un error. Revisa la actividad.".into()
            }
            Ok(End::Exited(_)) if process.activity == Activity::Benchmark => {
                if self.log.hashes.is_some_and(|hashes| hashes > 0) {
                    "Medición local finalizada.".into()
                } else {
                    "La GPU no reportó hashes completados. Revisa la actividad.".into()
                }
            }
            Ok(End::Exited(_)) => "Sesión finalizada.".into(),
            Ok(End::Stopped) => "Sesión detenida.".into(),
            Err(error) => format!("Error al finalizar Quantus. {error}"),
        });
        if let Activity::Pool = process.activity
            && let Some(account) = self.account.take()
        {
            self.check_credit(account, self.log.accepted > 0, cx);
        }
        cx.notify();
    }

    fn check_credit(&mut self, account: Account, accepted: bool, cx: &mut Context<Self>) {
        let status = self.message.clone().unwrap_or_default();
        self.credit_check = Some(cx.spawn(async move |view, cx| {
            let background = cx.background_executor().clone();
            let deadline = Instant::now() + Duration::from_secs(360);
            let account = std::sync::Arc::new(account);
            loop {
                let lookup = account.clone();
                let result = background.spawn(async move { lookup.balance() }).await;
                let expired = Instant::now() >= deadline;
                let done = view.update(cx, |this, cx| {
                    let mut done = !accepted || expired;
                    let message = match result {
                        Ok(balance) => {
                            this.balance = Some(balance);
                            if accepted && let Some(credit) = balance.credit_since(account.baseline)
                            {
                                done = true;
                                format!("Crédito verificado tras la sesión · {credit} SOL")
                            } else if !accepted {
                                format!("{status} Saldo consultado en unMineable.")
                            } else if expired {
                                "Participación aceptada. Todavía no aparece crédito en el saldo."
                                    .into()
                            } else {
                                "Participación aceptada. Esperando el crédito en SOL…".into()
                            }
                        }
                        Err(error) if done => format!("{status} {error}"),
                        Err(_) => {
                            "Participación aceptada. Reintentando la consulta del saldo…".into()
                        }
                    };
                    this.message = Some(message);
                    cx.notify();
                    done
                });
                if !matches!(done, Ok(false)) {
                    break;
                }
                background
                    .timer(
                        Duration::from_secs(30)
                            .min(deadline.saturating_duration_since(Instant::now())),
                    )
                    .await;
            }
        }));
    }

    fn replace_address(&mut self, candidate: &str) {
        let address = candidate.trim();
        if miner::valid_address(address) {
            self.credit_check = None;
            self.address = address.to_owned();
            self.balance = None;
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
        let previous = self.address.clone();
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
        if self.address != previous {
            self.credit_check = None;
            self.balance = None;
            self.message = None;
        }
        cx.notify();
    }
}

fn format_elapsed(seconds: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[test]
fn elapsed_time_keeps_counting_after_a_day() {
    assert_eq!(format_elapsed(90_061), "25:01:01");
}

fn format_rate(rate: f64) -> String {
    if rate >= 1_000_000.0 {
        format!("{:.2} MH/s", rate / 1_000_000.0)
    } else if rate >= 1_000.0 {
        format!("{:.2} kH/s", rate / 1_000.0)
    } else {
        format!("{rate:.2} H/s")
    }
    .replace('.', ",")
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
        .when(name == "Velocidad", |metric| {
            metric
                .bg(rgb(0x142b28))
                .border_color(rgb(0x285348))
                .text_color(rgb(GREEN))
        })
        .child(label(name))
        .child(
            div()
                .text_size(px(22.))
                .truncate()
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
                Activity::Pool => ("Minería en Metal", GREEN),
            }
        } else if self.checking_balance {
            ("Consultando saldo", AMBER)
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
                (running && !can_stop && !self.checking_balance)
                    .then(|| "Hay un minero activo fuera de esta ventana.".into())
            })
            .or_else(|| {
                (self.observed.is_some() && !self.engine_ready)
                    .then(|| "Instala el motor con scripts/setup-quantus.sh.".into())
            });
        let scope = match self.activity {
            Some(Activity::Benchmark) => "Benchmark local · 30 s",
            Some(Activity::Pool) => "Sesión de unMineable",
            None => "",
        };
        let exit = if can_stop { "Detener y salir" } else { "Salir" };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .px_6()
            .py_4()
            .border_b_1()
            .border_color(rgb(EDGE))
            .bg(rgb(0x131a21))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(gpui::img(self.icon.clone()).size(px(46.)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(21.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Quantus Metal"),
                            )
                            .child(label("Quantus QPoW  ·  Apple Metal")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(8.)).rounded_full().bg(rgb(status.1)))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(rgb(status.1))
                                    .child(status.0),
                            ),
                    )
                    .child(div().h(px(22.)).w(px(1.)).bg(rgb(EDGE)))
                    .child(
                        div()
                            .id("quit")
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .h(px(34.))
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(0x43505b))
                            .text_size(px(13.))
                            .cursor_pointer()
                            .hover(|style| {
                                style
                                    .bg(rgb(0x47232b))
                                    .border_color(rgb(0xb75c69))
                                    .text_color(rgb(0xffc0c2))
                            })
                            .child(exit)
                            .child(label("⌘Q"))
                            .on_click(|_, _, cx| cx.quit()),
                    ),
            );
        let content = div()
            .id("dashboard")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .px_6()
                    .py_4()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(
                                        if can_stop || matches!(self.observed, Some(Ok(true))) {
                                            "Sesión actual"
                                        } else if self.activity.is_some() {
                                            "Última sesión"
                                        } else {
                                            "Resumen"
                                        },
                                    ),
                            )
                            .child(div().text_color(rgb(MUTED)).text_size(px(12.)).child(scope)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(metric(
                                "Velocidad",
                                self.log.rate.map_or_else(|| "—".into(), format_rate),
                                "Hashes por segundo",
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
                            })
                            .child(metric(
                                "Saldo en SOL",
                                self.balance
                                    .map_or_else(|| "—".into(), |balance| balance.to_string()),
                                "Minería en unMineable",
                            )),
                    )
                    .children(self.managed.as_ref().map(|session| {
                        let seconds = session.started.elapsed().as_secs();
                        if session.activity == Activity::Pool {
                            return div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(label("Tiempo de minería"))
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_size(px(13.))
                                        .text_color(rgb(GREEN))
                                        .child(format_elapsed(seconds)),
                                );
                        }
                        let limit = 30;

                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div().flex_1().h(px(4.)).rounded_full().bg(rgb(EDGE)).child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(rgb(GREEN))
                                        .w(gpui::relative((seconds as f32 / limit as f32).min(1.))),
                                ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(MUTED))
                                    .child(format!(
                                        "{:02}:{:02} / {:02}:{:02}",
                                        seconds / 60,
                                        seconds % 60,
                                        limit / 60,
                                        limit % 60
                                    )),
                            )
                    }))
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
                                            .child("Minería en pool"),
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
                                    .child(label("Minería continua · Sin límite de tiempo"))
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
                                    .child(label(
                                        "30 s · GPU Metal · 2 millones de nonces por lote",
                                    ))
                                    .child(
                                        button(
                                            "balance",
                                            "Consultar saldo",
                                            !running && miner::valid_address(&self.address),
                                            false,
                                        )
                                        .on_click(cx.listener(Self::refresh_balance)),
                                    ),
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
                                            .child("Registro de actividad"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(MUTED))
                                            .child("Últimas 5 líneas"),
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
                                            .map(|line| div().truncate().child(line)),
                                    ),
                            ),
                    ),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .child(header)
            .child(content)
    }
}

#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let main_thread = MainThreadMarker::new().expect("GPUI must start on the main thread");
    let data = NSData::with_bytes(include_bytes!("../assets/QuantusMetal.icns"));
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        let application = NSApplication::sharedApplication(main_thread);
        // AppKit receives a non-null image.
        unsafe { application.setApplicationIconImage(Some(&image)) };
    }
}

fn default_paths() -> Paths {
    #[cfg(target_os = "macos")]
    if let Ok(executable) = std::env::current_exe()
        && let Some(bundle) = executable.ancestors().nth(3)
        && bundle
            .extension()
            .is_some_and(|extension| extension == "app")
        && let Some(home) = std::env::home_dir()
    {
        if let Some(project) = bundle.ancestors().nth(3)
            && bundle.parent() == Some(project.join("target/desktop").as_path())
            && project.join("scripts/setup-quantus.sh").is_file()
        {
            return Paths::new(project.to_owned());
        }
        return Paths::installed(&home);
    }
    Paths::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."))
}

fn main() {
    let mut args = std::env::args_os().skip(1).peekable();
    let status_only = args.next_if(|arg| arg == "--status").is_some();
    let paths = args
        .next()
        .map_or_else(default_paths, |root| Paths::new(PathBuf::from(root)));
    if status_only {
        let snapshot = paths.inspect();
        println!("Miner processes: {:?}", snapshot.processes);
        println!("Quantus engine installed: {}", snapshot.engine_ready);
        println!("Pool log: {:?}", snapshot.pool);
        println!("Benchmark log: {:?}", snapshot.benchmark);
        return;
    }
    gpui_platform::application().run(move |cx: &mut App| {
        #[cfg(target_os = "macos")]
        set_dock_icon();

        install_menus(cx);
        let bounds = Bounds::centered(None, size(px(870.), px(735.)), cx);
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Quantus Metal".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(760.), px(510.))),
                ..Default::default()
            },
            |_, cx| cx.new(|cx| Dashboard::new(paths, cx)),
        )
        .expect("could not open the Quantus Metal window");
        cx.activate(true);
    });
}
