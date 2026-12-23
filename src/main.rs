//! agent-tray: a tray icon whose layer-shell popup shows AI agent usage limits.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use agent_tray::config::{Account, Config, Provider};
use agent_tray::daily::{self, DayModel, LogCache};
use agent_tray::state::{self, Cache};
use agent_tray::usage::{self, Window};
use agent_tray::{demo, fetch, format};
use anyhow::Context;
use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

const APP_ID: &str = "dev.agenttray.AgentTray";
/// iNiR's `TrayService.smartToggle` matches the tray id against open windows'
/// app ids and titles, so a generic id like "claude" would focus a browser tab.
const TRAY_ID: &str = "inir-agent-tray";
/// How often the worker wakes to poll accounts whose next try is due.
const TICK: Duration = Duration::from_secs(30);
const MANUAL_COOLDOWN: Duration = Duration::from_secs(10);
const SESSION_SECS: i64 = 5 * 3600;
const WEEK_SECS: i64 = 7 * 86400;

const CSS: &str = "
.panel { background: rgba(20, 20, 24, 0.96); border-radius: 14px; padding: 14px; color: #eee; }
.title { font-weight: bold; font-size: 15px; }
.card { background: rgba(255, 255, 255, 0.05); border-radius: 10px; padding: 10px; }
.stale { opacity: 0.6; }
.error { color: #f88; font-size: 11px; }
.dim { font-size: 12px; opacity: 0.7; }
.day { font-weight: bold; font-size: 12px; }
";

enum UiMsg {
    Toggle,
    Refresh,
    Quit,
    Snapshot {
        generation: u64,
        accounts: Vec<state::Account>,
        /// Tokens per local day and model, from Claude and Codex logs.
        totals: DayModel,
    },
}

struct Tray {
    tx: mpsc::Sender<UiMsg>,
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        TRAY_ID.into()
    }

    fn title(&self) -> String {
        "Agents".into()
    }

    fn status(&self) -> ksni::Status {
        // iNiR hides Passive items (`tray.filterPassive`).
        ksni::Status::Active
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![robot_icon()]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(UiMsg::Toggle);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: "Refresh".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(UiMsg::Refresh);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(UiMsg::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// White 22x22 robot head; iNiR's classic bar tints monochrome pixmaps.
fn robot_icon() -> ksni::Icon {
    const N: i32 = 22;
    let solid = |x: i32, y: i32| {
        let antenna = (10..12).contains(&x) && (2..6).contains(&y);
        let head = (3..19).contains(&x) && (6..18).contains(&y);
        let eye = (9..12).contains(&y) && ((6..9).contains(&x) || (13..16).contains(&x));
        let mouth = y == 14 && (8..14).contains(&x);
        antenna || (head && !eye && !mouth)
    };
    let data = (0..N)
        .flat_map(|y| (0..N).map(move |x| (x, y)))
        .flat_map(|(x, y)| if solid(x, y) { [255; 4] } else { [0; 4] })
        .collect();
    ksni::Icon {
        width: N,
        height: N,
        data,
    }
}

fn cache_key(account: &Account) -> String {
    format!("{:?}:{}", account.provider, account.config_dir.display())
}

/// Log directories to tally, once each: two accounts may share a home.
/// Antigravity keeps its logs as protobuf in SQLite, so it is not tallied.
fn log_roots(config: &Config) -> Vec<(PathBuf, Provider)> {
    let mut roots: Vec<(PathBuf, Provider)> = Vec::new();
    for a in &config.accounts {
        let root = match a.provider {
            Provider::Claude => a.config_dir.join("projects"),
            Provider::Codex => a.config_dir.join("sessions"),
            Provider::Agy => continue,
        };
        if !roots.iter().any(|(r, _)| *r == root) {
            roots.push((root, a.provider));
        }
    }
    roots
}

fn tally(logs: &mut LogCache, roots: &[(PathBuf, Provider)]) {
    let seen = roots.iter().flat_map(|(r, _)| daily::scan(r)).collect();
    logs.refresh(seen, |path| {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        match roots.iter().find(|(r, _)| path.starts_with(r)) {
            Some((_, Provider::Codex)) => daily::parse_codex(&text, daily::local_day),
            _ => daily::parse_claude(&text, daily::local_day),
        }
    });
}

/// Polls accounts and tallies logs off the GTK thread; one fetch at a time, so
/// `codex app-server` never runs twice concurrently.
fn worker(
    config: &Config,
    cache_dir: &Path,
    refresh: &mpsc::Receiver<()>,
    ui: &mpsc::Sender<UiMsg>,
) {
    let state_path = cache_dir.join("state.json");
    let logs_path = cache_dir.join("logs.json");
    let cache = state::load_json::<Cache>(&state_path);
    let mut logs: LogCache = state::load_json(&logs_path);
    let roots = log_roots(config);
    let mut accounts: Vec<state::Account> = config
        .accounts
        .iter()
        .map(|a| {
            let mut s = state::Account::default();
            s.usage = cache.get(&cache_key(a)).cloned();
            s.stale = s.usage.is_some();
            s
        })
        .collect();
    let mut generation = 0;
    let mut send = |accounts: &[state::Account], logs: &LogCache| {
        generation += 1;
        ui.send(UiMsg::Snapshot {
            generation,
            accounts: accounts.to_vec(),
            totals: logs.totals(),
        })
        .is_ok()
    };
    // Show the cached values before the first, possibly slow, fetch.
    send(&accounts, &logs);
    let mut forced = false;
    let mut last_manual: Option<Instant> = None;
    loop {
        for (cfg, st) in config.accounts.iter().zip(&mut accounts) {
            let now = chrono::Utc::now().timestamp();
            if st.due(now) || (forced && st.due_on_refresh(now)) {
                let outcome = fetch::fetch(cfg);
                st.apply(outcome, chrono::Utc::now().timestamp());
            }
        }
        let cache: Cache = config
            .accounts
            .iter()
            .zip(&accounts)
            .filter_map(|(c, s)| Some((cache_key(c), s.usage.clone()?)))
            .collect();
        if let Err(e) = state::save_json(&state_path, &cache) {
            eprintln!("agent-tray: saving {}: {e}", state_path.display());
        }
        // Usage first: the first tally reads every past log and can take a while.
        if !send(&accounts, &logs) {
            return;
        }
        tally(&mut logs, &roots);
        if let Err(e) = state::save_json(&logs_path, &logs) {
            eprintln!("agent-tray: saving {}: {e}", logs_path.display());
        }
        if !send(&accounts, &logs) {
            return;
        }
        forced = match refresh.recv_timeout(TICK) {
            Ok(()) => {
                let allowed = last_manual.is_none_or(|t| t.elapsed() >= MANUAL_COOLDOWN);
                if allowed {
                    last_manual = Some(Instant::now());
                }
                allowed
            }
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => return,
        };
    }
}

fn provider_name(p: Provider) -> &'static str {
    match p {
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
        Provider::Agy => "Antigravity",
    }
}

/// The agent's mark from `<dir>/<provider>.svg`, which the user supplies: the
/// marks are the vendors' trademarks, so agent-tray ships none.
fn provider_mark(p: Provider, dir: &Path) -> Option<gtk::Svg> {
    let file = match p {
        Provider::Claude => "claude.svg",
        Provider::Codex => "codex.svg",
        Provider::Agy => "agy.svg",
    };
    let svg = std::fs::read(dir.join(file)).ok()?;
    Some(gtk::Svg::from_bytes(&glib::Bytes::from_owned(svg)))
}

/// "Provider · label · plan", leaving out an empty plan and a label that only
/// repeats the provider, as the default config's labels do.
fn card_title(a: &Account) -> String {
    let provider = provider_name(a.provider);
    let label = Some(a.label.as_str()).filter(|l| *l != provider);
    let plan = Some(a.plan.as_str()).filter(|p| !p.is_empty());
    [Some(provider), label, plan]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn bar(name: &str, window_secs: i64, w: Option<&Window>, now: i64) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Vertical, 3);
    let labels = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let left = gtk::Label::new(Some(name));
    left.set_hexpand(true);
    left.set_xalign(0.0);
    left.add_css_class("dim");
    let w = w.map(|w| w.as_of(now));
    let w = w.as_ref();
    let right_text = match w {
        Some(w) => match w.resets_at {
            Some(r) => format!("{:.0}% · {}", w.percent, format::remaining(r - now)),
            None => format!("{:.0}%", w.percent),
        },
        None => "—".into(),
    };
    let right = gtk::Label::new(Some(&right_text));
    right.add_css_class("dim");
    labels.append(&left);
    labels.append(&right);

    let fraction = w.map_or(0.0, |w| w.percent / 100.0);
    let pace = w.and_then(|w| usage::pace(window_secs, w.resets_at, now));
    let area = gtk::DrawingArea::new();
    area.set_content_height(6);
    area.set_hexpand(true);
    area.set_draw_func(move |_, cr, width, height| {
        let (w, h) = (f64::from(width), f64::from(height));
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.12);
        cr.rectangle(0.0, 0.0, w, h);
        let _ = cr.fill();
        cr.set_source_rgba(0.88, 0.88, 0.88, 1.0);
        cr.rectangle(0.0, 0.0, w * fraction, h);
        let _ = cr.fill();
        if let Some(p) = pace {
            cr.set_source_rgba(1.0, 0.55, 0.2, 1.0);
            cr.rectangle((w * p - 1.0).max(0.0), 0.0, 2.0, h);
            let _ = cr.fill();
        }
    });
    row.append(&labels);
    row.append(&area);
    row
}

fn render(list: &gtk::Box, config: &Config, marks_dir: Option<&Path>, accounts: &[state::Account]) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    let now = chrono::Utc::now().timestamp();
    for (cfg, st) in config.accounts.iter().zip(accounts) {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        card.add_css_class("card");
        if st.stale {
            card.add_css_class("stale");
        }
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        if let Some(svg) = marks_dir.and_then(|d| provider_mark(cfg.provider, d)) {
            let mark = gtk::Image::from_paintable(Some(&svg));
            mark.set_pixel_size(16);
            heading.append(&mark);
        }
        heading.append(&gtk::Label::new(Some(&card_title(cfg))));
        card.append(&heading);
        if let Some(e) = &st.error {
            let l = gtk::Label::new(Some(e));
            l.set_xalign(0.0);
            l.add_css_class("error");
            card.append(&l);
        }
        let u = st.usage.clone().unwrap_or_default();
        card.append(&bar("Weekly (7d)", WEEK_SECS, u.weekly.as_ref(), now));
        card.append(&bar("Session (5h)", SESSION_SECS, u.session.as_ref(), now));
        if let Some(r) = u.free_resets {
            let l = gtk::Label::new(Some(&r.text(now)));
            l.set_xalign(0.0);
            l.add_css_class("dim");
            card.append(&l);
        }
        list.append(&card);
    }
}

fn day_total(models: &std::collections::BTreeMap<String, u64>) -> u64 {
    models.values().sum()
}

fn today_text(totals: &DayModel) -> String {
    let today = chrono::Local::now().date_naive();
    let n = totals.get(&today).map_or(0, day_total);
    format!("{} TOKENS TODAY", format::tokens(n))
}

/// Last seven local days, newest first, each with its per-model tokens.
fn render_breakdown(view: &gtk::Box, totals: &DayModel) {
    while let Some(child) = view.first_child() {
        view.remove(&child);
    }
    let today = chrono::Local::now().date_naive();
    let since = today - chrono::Days::new(6);
    let recent: Vec<_> = totals.range(since..=today).rev().collect();
    if recent.is_empty() {
        let l = gtk::Label::new(Some("No tokens in the last 7 days"));
        l.add_css_class("dim");
        view.append(&l);
    }
    for (day, models) in recent {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
        card.add_css_class("card");
        card.append(&row(
            &day.format("%a %m/%d").to_string(),
            &format::tokens(day_total(models)),
            "day",
        ));
        let mut by_size: Vec<_> = models.iter().collect();
        by_size.sort_by(|a, b| b.1.cmp(a.1));
        for (model, n) in by_size {
            card.append(&row(model, &format::tokens(*n), "dim"));
        }
        view.append(&card);
    }
}

fn row(left: &str, right: &str, class: &str) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let l = gtk::Label::new(Some(left));
    l.set_hexpand(true);
    l.set_xalign(0.0);
    l.add_css_class(class);
    let r = gtk::Label::new(Some(right));
    r.add_css_class(class);
    b.append(&l);
    b.append(&r);
    b
}

fn close_button(popup: &gtk::Window) -> gtk::Button {
    let button = gtk::Button::with_label("Close");
    let popup = popup.clone();
    button.connect_clicked(move |_| popup.set_visible(false));
    button
}

/// In the popup header, not only in the tray menu: that menu opens under the
/// Overlay popup. Quit stays in the menu only, as quitting needs no open popup.
fn refresh_button(tx: &mpsc::Sender<UiMsg>) -> gtk::Button {
    let button = gtk::Button::from_icon_name("view-refresh-symbolic");
    button.set_tooltip_text(Some("Refresh now"));
    let tx = tx.clone();
    button.connect_clicked(move |_| {
        let _ = tx.send(UiMsg::Refresh);
    });
    button
}

// Not closed on focus loss: niri moves focus with the pointer, so it hid when left.
fn hide_on_escape(popup: &gtk::ApplicationWindow) {
    let w = popup.clone();
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key != gdk::Key::Escape {
            return glib::Propagation::Proceed;
        }
        w.set_visible(false);
        glib::Propagation::Stop
    });
    popup.add_controller(keys);
}

/// Where the popup's data comes from.
#[derive(Clone)]
enum Mode {
    /// Fetch usage and read logs; marks from `marks_dir`, caches in `cache_dir`.
    Live {
        marks_dir: PathBuf,
        cache_dir: PathBuf,
    },
    /// `--demo [file]`: the file's dummy data and no marks, to check the popup
    /// without fetching.
    Demo {
        accounts: Vec<state::Account>,
        totals: DayModel,
    },
}

/// Starts feeding snapshots to the popup and returns where its marks come from.
fn start(
    mode: Mode,
    config: &Config,
    work_rx: mpsc::Receiver<()>,
    ui_tx: mpsc::Sender<UiMsg>,
) -> Option<PathBuf> {
    match mode {
        Mode::Live {
            marks_dir,
            cache_dir,
        } => {
            let config = config.clone();
            std::thread::spawn(move || worker(&config, &cache_dir, &work_rx, &ui_tx));
            Some(marks_dir)
        }
        Mode::Demo { accounts, totals } => {
            let _ = ui_tx.send(UiMsg::Snapshot {
                generation: 1,
                accounts,
                totals,
            });
            None
        }
    }
}

fn build(app: &gtk::Application, config: Config, mode: Mode) -> anyhow::Result<()> {
    let (ui_tx, ui_rx) = mpsc::channel();
    let (work_tx, work_rx) = mpsc::channel();
    // At login the bar's tray watcher may not exist yet; ksni registers once it does.
    let tray = ksni::blocking::TrayMethods::assume_sni_available(Tray { tx: ui_tx.clone() }, true)
        .spawn()
        .context("registering the tray icon")?;
    let refresh = refresh_button(&ui_tx);
    let marks_dir = start(mode, &config, work_rx, ui_tx);

    let css = gtk::CssProvider::new();
    css.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(
        &gdk::Display::default().context("no display")?,
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Agents")
        .default_width(380)
        .build();
    window.init_layer_shell();
    window.set_namespace(Some("agent-tray"));
    window.set_layer(Layer::Overlay);
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Right, true);
    window.set_margin(Edge::Top, 10);
    window.set_margin(Edge::Right, 10);
    window.set_keyboard_mode(KeyboardMode::OnDemand);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
    root.add_css_class("panel");
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = gtk::Label::new(Some("Agents"));
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.add_css_class("title");
    let today_label = gtk::Label::new(None);
    today_label.add_css_class("dim");
    let details = gtk::ToggleButton::with_label("📄");
    details.set_tooltip_text(Some("Tokens by day and model"));
    header.append(&title);
    header.append(&today_label);
    header.append(&refresh);
    header.append(&details);
    root.append(&header);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let breakdown = gtk::Box::new(gtk::Orientation::Vertical, 10);
    // Homogeneous on purpose: the popup keeps the breakdown's height in both views, so it
    // does not resize when 📄 is toggled. The blank space under the usage view comes from this.
    let stack = gtk::Stack::new();
    stack.add_named(&list, Some("usage"));
    stack.add_named(&breakdown, Some("breakdown"));
    {
        let stack = stack.clone();
        details.connect_toggled(move |b| {
            stack.set_visible_child_name(if b.is_active() { "breakdown" } else { "usage" });
        });
    }
    root.append(&stack);
    root.append(&close_button(window.upcast_ref()));
    window.set_child(Some(&root));

    hide_on_escape(&window);

    let hold = app.hold();
    let app = app.clone();
    let mut shown = 0;
    glib::timeout_add_local(Duration::from_millis(100), move || {
        // Owned here so the tray and the application live as long as this loop.
        let _alive = (&tray, &hold);
        while let Ok(msg) = ui_rx.try_recv() {
            match msg {
                UiMsg::Toggle => window.set_visible(!window.is_visible()),
                UiMsg::Refresh => {
                    let _ = work_tx.send(());
                }
                UiMsg::Quit => {
                    app.quit();
                    return glib::ControlFlow::Break;
                }
                UiMsg::Snapshot {
                    generation,
                    accounts,
                    totals,
                } => {
                    if state::accept(&mut shown, generation) {
                        render(&list, &config, marks_dir.as_deref(), &accounts);
                        render_breakdown(&breakdown, &totals);
                        today_label.set_text(&today_text(&totals));
                    }
                }
            }
        }
        glib::ControlFlow::Continue
    });
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let demo_at = args.iter().position(|a| a == "--demo");
    let (app_id, config, mode) = if let Some(i) = demo_at {
        // Without a file, the sample in fixtures/, built in so it works from anywhere.
        let (name, text) = match args.get(i + 1) {
            Some(path) => (
                path.as_str(),
                std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?,
            ),
            None => (
                "fixtures/demo.toml",
                include_str!("../fixtures/demo.toml").to_owned(),
            ),
        };
        let now = chrono::Utc::now();
        let demo = demo::parse(&text, now.timestamp(), daily::local_day(now))
            .with_context(|| format!("reading {name}"))?;
        let mode = Mode::Demo {
            accounts: demo.accounts,
            totals: demo.totals,
        };
        // Its own app id, so a running agent-tray does not take over the launch.
        (format!("{APP_ID}.Demo"), demo.config, mode)
    } else {
        let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
        let config_dir = home.join(".config/agent-tray");
        let config_path = config_dir.join("config.toml");
        let config = match std::fs::read_to_string(&config_path) {
            Ok(text) => Config::parse(&text, &home)
                .with_context(|| format!("reading {}", config_path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::fallback(&home),
            Err(e) => return Err(e).with_context(|| format!("reading {}", config_path.display())),
        };
        let cache_dir = std::env::var_os("XDG_CACHE_HOME")
            .map_or_else(|| home.join(".cache"), PathBuf::from)
            .join("agent-tray");
        let mode = Mode::Live {
            marks_dir: config_dir,
            cache_dir,
        };
        (APP_ID.to_owned(), config, mode)
    };

    let app = gtk::Application::builder().application_id(app_id).build();
    app.connect_activate(move |app| {
        // A second launch re-activates the running instance; build only once.
        if !app.windows().is_empty() {
            return;
        }
        if let Err(e) = build(app, config.clone(), mode.clone()) {
            eprintln!("agent-tray: {e:#}");
            app.quit();
        }
    });
    app.run_with_args::<&str>(&[]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    fn close_button_hides_popup() {
        let popup = gtk::Window::new();
        popup.set_visible(true);
        close_button(&popup).emit_clicked();
        assert!(!popup.is_visible());
    }

    #[gtk::test]
    fn refresh_button_sends_refresh() {
        let (tx, rx) = mpsc::channel();
        refresh_button(&tx).emit_clicked();
        assert!(matches!(rx.try_recv(), Ok(UiMsg::Refresh)), "Refresh sent");
    }

    #[gtk::test]
    fn provider_mark_reads_the_users_svg_and_is_none_without_one() {
        let dir = std::env::temp_dir().join(format!("agent-tray-marks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        std::fs::write(
            dir.join("codex.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24"/></svg>"#,
        )
        .expect("write mark");

        let mark = provider_mark(Provider::Codex, &dir).expect("codex.svg is read");
        assert!(
            mark.intrinsic_width() > 0 && mark.intrinsic_height() > 0,
            "mark has no size"
        );
        assert!(
            provider_mark(Provider::Claude, &dir).is_none(),
            "no claude.svg, no mark"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn card_title_skips_label_equal_to_provider() {
        let account = |label: &str, plan: &str| Account {
            provider: Provider::Claude,
            label: label.into(),
            plan: plan.into(),
            config_dir: PathBuf::new(),
        };
        assert_eq!(card_title(&account("Claude", "")), "Claude");
        assert_eq!(card_title(&account("Claude", "Max")), "Claude · Max");
        assert_eq!(card_title(&account("Work", "")), "Claude · Work");
        assert_eq!(card_title(&account("Work", "Max")), "Claude · Work · Max");
    }
}
