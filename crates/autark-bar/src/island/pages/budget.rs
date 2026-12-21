//! The Budget page: what the payday leaves, from the same plan, settings and files that `autark-budget` uses.
//!
//! The top row says what is left today, what is left this payday and when the next payday is. Under it, on the left,
//! the bills that are still to be paid before that payday (the electricity bill the meter projects counts, marked with a
//! `~` while it is an estimate); on the right, a price field that answers "Can I afford this?" as you type. One row of
//! buttons, the spending buttons of the plan and Other, logs the amount in the field as spent today, as
//! `autark-budget spend` does. Open Budget starts the window.
//!
//! Reading: the page reads `budget.toml` and the data files when it is opened, and again when a file monitor (inotify,
//! no timer) says one of them changed, for as long as it is the shown page. Closed, it holds nothing: no monitor, no
//! data. The page does not mind the day turning over while it is open; closing and opening it reads the day again.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use autark_finance::afford::{self, Verdict};
use autark_finance::electric;
use autark_finance::money::Money;
use autark_finance::obligation::Confidence;
use autark_finance::payday::{self, Estimate, Payment};
use autark_finance::plan;
use autark_finance::spending::{self, Spend};
use autark_finance::store::Store;
use chrono::NaiveDate;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use serde::Deserialize;

use super::tiles;
use super::{ModulePage, PageEvent};

/// The page, or `None` while it is not built.
pub fn page() -> Option<Rc<dyn ModulePage>> {
    Some(Page::new(Store::default_dir()))
}

/// A folder to watch and what says that a file in it is one the page reads.
type Watched = (PathBuf, fn(&str) -> bool);

/// The height kept for the answer under the price field.
const ANSWER_HEIGHT: i32 = 52;

/// The most bills the page lists; the rest are counted.
const MAX_DUE: usize = 4;
/// The most spending buttons besides Other (a plan can have more; the window has them all).
const MAX_BUTTONS: usize = 5;

// ---------------------------------------------------------------------------------------------------------------------
// What the page shows, worked out from the files. No widgets.

/// The part of `budget.toml` the page reads: the same two tables `autark-budget` has.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub electric: electric::Config,
    pub finance: plan::Config,
}

impl Settings {
    pub fn load() -> Settings {
        autark_common::config::load("budget")
    }
}

/// A bill still to be paid before the next payday.
#[derive(Clone, Debug, PartialEq)]
pub struct Due {
    pub name: String,
    pub amount: Money,
    pub due: NaiveDate,
    /// Not a fixed amount: worked out from the meter, or a placeholder.
    pub estimate: bool,
}

/// What the top of the page says.
#[derive(Clone, Debug, PartialEq)]
pub struct Glance {
    /// Today's share of the payday, less what was spent today (negative once today is over).
    pub today_left: Money,
    /// Today's share before anything was spent today.
    pub today_budget: Money,
    /// What the payday has left, counting what was spent.
    pub left: Money,
    pub days_left: i64,
    pub next_payday: NaiveDate,
    /// Unpaid items of this payday, soonest first.
    pub due: Vec<Due>,
}

/// Everything read from the files, so that the page answers from it as you type and reads nothing more.
pub struct Loaded {
    settings: Settings,
    payments: Vec<Payment>,
    spends: Vec<Spend>,
    estimates: Vec<Estimate>,
    today: NaiveDate,
}

impl Loaded {
    pub fn new(
        settings: Settings,
        payments: Vec<Payment>,
        spends: Vec<Spend>,
        estimates: Vec<Estimate>,
        today: NaiveDate,
    ) -> Loaded {
        Loaded {
            settings,
            payments,
            spends,
            estimates,
            today,
        }
    }

    /// Reads the files. The electricity bill the meter projects joins the plan as an estimate, as it does in the window.
    pub fn read(settings: Settings, store: &Store, today: NaiveDate) -> Loaded {
        let plan = electric::plan(&settings.electric, &store.readings(), &store.bills(), today);
        let obligation = plan.obligation();
        let estimate = Estimate {
            item: obligation.monthly_item(),
            confidence: obligation.confidence,
        };
        Loaded::new(
            settings,
            store.payments(),
            store.spending(),
            vec![estimate],
            today,
        )
    }

    /// The spending buttons: the plan's, as many as fit.
    pub fn categories(&self) -> Vec<String> {
        self.settings
            .finance
            .categories
            .iter()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("other"))
            .take(MAX_BUTTONS)
            .collect()
    }

    /// `None` when no paydays are set.
    pub fn glance(&self) -> Option<Glance> {
        let period = payday::periods(
            &self.settings.finance,
            &self.payments,
            &self.estimates,
            self.today,
            1,
        )
        .into_iter()
        .next()?;
        let summary = spending::summarize(&period, &self.spends, self.today);
        let mut due: Vec<Due> = period
            .lines
            .iter()
            .filter(|line| !line.paid)
            .map(|line| Due {
                name: line.name.clone(),
                amount: line.amount,
                due: line.due,
                estimate: line.confidence != Confidence::Firm,
            })
            .collect();
        due.sort_by(|a, b| a.due.cmp(&b.due).then_with(|| a.name.cmp(&b.name)));
        Some(Glance {
            today_left: summary.today_left,
            today_budget: summary.today_budget,
            left: summary.left,
            days_left: summary.days_left,
            next_payday: period.end,
            due,
        })
    }

    /// Whether `amount` fits in what this payday has left; `None` with no paydays set.
    pub fn afford(&self, amount: Money) -> Option<Verdict> {
        afford::afford(
            &self.settings.finance,
            &self.payments,
            &self.estimates,
            &self.spends,
            amount,
            self.today,
        )
    }
}

/// An amount as typed in the field: more than nothing, in pesos.
pub fn amount_of(text: &str) -> Option<Money> {
    Money::parse(text).filter(|money| money.centavos() > 0)
}

/// Logs `amount` as spent `today` on `category` (empty is Other), the way `autark-budget spend` does.
pub fn spend(store: &Store, amount: Money, category: &str, today: NaiveDate) -> Result<(), String> {
    store
        .add_spending(&Spend {
            date: today,
            amount,
            category: category.to_owned(),
            note: String::new(),
        })
        .map_err(|err| format!("could not save: {err}"))
}

/// "15 Nov".
fn day(date: NaiveDate) -> String {
    date.format("%-d %b").to_string()
}

/// How far away a payday is, in words for the caption under its date.
pub fn away(today: NaiveDate, date: NaiveDate) -> String {
    match (date - today).num_days() {
        ..=0 => "today".to_owned(),
        1 => "tomorrow".to_owned(),
        n => format!("in {n} days"),
    }
}

/// The answer to "Can I afford this?" in a few words.
pub fn verdict_line(verdict: &Verdict) -> String {
    let days = if verdict.days_left == 1 {
        "today".to_owned()
    } else {
        format!("{} days", verdict.days_left)
    };
    if verdict.fits {
        let mut line = format!(
            "Yes. {} would be left, {} a day for {days} (now {}).",
            verdict.left - verdict.amount,
            verdict.per_day_after,
            verdict.per_day_now,
        );
        if verdict.tight {
            line.push_str(" That is tight.");
        }
        return line;
    }
    let mut line = format!(
        "Not this payday: {} over the {} left.",
        verdict.short_by,
        verdict.left.max_zero(),
    );
    match verdict.next_fit {
        Some((start, left)) => line.push_str(&format!(" {} leaves {left}.", day(start))),
        None => line.push_str(" No payday in six months leaves enough."),
    }
    line
}

/// What the answer line says for what is in the field.
pub fn answer(loaded: Option<&Loaded>, text: &str) -> (String, bool) {
    if text.trim().is_empty() {
        return ("Type a price to see if it fits.".to_owned(), true);
    }
    let Some(amount) = amount_of(text) else {
        return ("That is not an amount.".to_owned(), false);
    };
    match loaded.and_then(|loaded| loaded.afford(amount)) {
        Some(verdict) => (verdict_line(&verdict), verdict.fits),
        None => ("Set your paydays in Budget first.".to_owned(), false),
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The widgets.

struct Stat {
    root: gtk::Box,
    figure: gtk::Label,
    caption: gtk::Label,
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for class in classes {
        l.add_css_class(class);
    }
    l
}

fn stat(title: &str) -> Stat {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 1);
    root.add_css_class("island-card");
    root.set_hexpand(true);
    root.set_homogeneous(false);
    let head = label(title, &["island-card-title"]);
    let figure = label("", &["island-big", "island-bd-figure"]);
    let caption = label("", &["island-caption"]);
    caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
    root.append(&head);
    root.append(&figure);
    root.append(&caption);
    Stat {
        root,
        figure,
        caption,
    }
}

fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

struct Page {
    me: std::rc::Weak<Page>,
    widget: gtk::Box,
    today: Stat,
    left: Stat,
    next: Stat,
    body: gtk::Box,
    empty: gtk::Label,
    due_title: gtk::Label,
    due_rows: gtk::Box,
    entry: gtk::Entry,
    answer: gtk::Label,
    /// What the last button press did, under the field until a price is typed (a reload of the files must not wipe it).
    told: RefCell<Option<String>>,
    spend_label: gtk::Label,
    chips: gtk::Box,
    dir: PathBuf,
    loaded: RefCell<Option<Loaded>>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
    reload_queued: Cell<bool>,
    active: Cell<bool>,
    events: RefCell<Option<tiles::Events>>,
}

impl Page {
    fn new(dir: PathBuf) -> Rc<Page> {
        autark_common::theme::install(include_str!("budget.css"));
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.add_css_class("island-budget");

        let today = stat("Left today");
        let left = stat("Left this payday");
        let next = stat("Next payday");
        let stats = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        stats.set_homogeneous(true);
        for s in [&today, &left, &next] {
            stats.append(&s.root);
        }
        widget.append(&stats);

        let body = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let due_column = gtk::Box::new(gtk::Orientation::Vertical, 3);
        due_column.set_size_request(236, -1);
        let due_title = label("", &["island-card-title"]);
        let due_rows = gtk::Box::new(gtk::Orientation::Vertical, 2);
        due_column.append(&due_title);
        due_column.append(&due_rows);
        body.append(&due_column);

        let ask = gtk::Box::new(gtk::Orientation::Vertical, 4);
        ask.set_hexpand(true);
        ask.append(&label("Can I afford this?", &["island-card-title"]));
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("₱ price"));
        entry.set_input_purpose(gtk::InputPurpose::Number);
        entry.set_max_length(14);
        entry.add_css_class("island-search");
        entry.add_css_class("island-bd-entry");
        let answer = label("", &["island-bd-answer"]);
        answer.set_wrap(true);
        answer.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        answer.set_max_width_chars(34);
        answer.set_valign(gtk::Align::Start);
        answer.set_yalign(0.0);
        // Room for the longest answer (three lines), so that the card does not change size while a price is typed:
        // telling the Island of a change on every key would redraw the card and take the keyboard from the field.
        answer.set_size_request(-1, ANSWER_HEIGHT);
        ask.append(&entry);
        ask.append(&answer);
        body.append(&ask);
        widget.append(&body);

        let empty = label(
            "No paydays are set yet. Open Budget to set them.",
            &["island-caption", "island-bd-empty"],
        );
        empty.set_wrap(true);
        empty.set_visible(false);
        widget.append(&empty);

        let foot = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let spend_label = label("Spent on", &["island-caption"]);
        let chips = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let open = gtk::Button::new();
        open.add_css_class("island-quick");
        open.set_focusable(false);
        open.set_tooltip_text(Some("Open the Budget window"));
        let open_row = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        open_row.append(&gtk::Image::from_icon_name("lucide-external-link-symbolic"));
        open_row.append(&gtk::Label::new(Some("Open Budget")));
        open.set_child(Some(&open_row));
        foot.append(&spend_label);
        foot.append(&chips);
        let gap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        gap.set_hexpand(true);
        foot.append(&gap);
        foot.append(&open);
        widget.append(&foot);
        widget.set_visible(false);

        let page = Rc::new_cyclic(|me| Page {
            me: me.clone(),
            widget,
            today,
            left,
            next,
            body,
            empty,
            due_title,
            due_rows,
            entry,
            answer,
            told: RefCell::default(),
            spend_label,
            chips,
            dir,
            loaded: RefCell::default(),
            monitors: RefCell::default(),
            reload_queued: Cell::new(false),
            active: Cell::new(false),
            events: RefCell::default(),
        });
        let weak = Rc::downgrade(&page);
        page.entry.connect_changed({
            let weak = weak.clone();
            move |entry| {
                if let Some(page) = weak.upgrade() {
                    if !entry.text().is_empty() {
                        page.told.borrow_mut().take();
                    }
                    page.show_answer();
                }
            }
        });
        open.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                tiles::run_after_hide(&page.events.borrow(), &["autark-budget"]);
            }
        });
        page
    }

    fn send(&self, event: PageEvent) {
        if let Some(f) = self.events.borrow().as_ref() {
            f(event);
        }
    }

    // ---- reading ------------------------------------------------------------------------------------------------

    fn today() -> NaiveDate {
        chrono::Local::now().date_naive()
    }

    fn reload(&self) {
        let store = Store::open(&self.dir);
        *self.loaded.borrow_mut() = Some(Loaded::read(Settings::load(), &store, Self::today()));
        self.render();
        self.send(PageEvent::Changed);
    }

    /// Reads again once the main loop is idle, however many files changed.
    fn reload_soon(&self) {
        if self.reload_queued.replace(true) {
            return;
        }
        let weak = self.me.clone();
        glib::idle_add_local_once(move || {
            if let Some(page) = weak.upgrade() {
                page.reload_queued.set(false);
                if page.active.get() {
                    page.reload();
                }
            }
        });
    }

    fn watch(&self) {
        let mut monitors = Vec::new();
        let config = autark_common::config::paths("budget")
            .into_iter()
            .next()
            .and_then(|path| path.parent().map(Path::to_path_buf));
        // (folder, whether a file in it is one the page reads)
        let folders: [Watched; 2] = [
            (self.dir.clone(), |name| name.ends_with(".jsonl")),
            (config.unwrap_or_default(), |name| name == "budget.toml"),
        ];
        for (folder, mine) in folders {
            if folder.as_os_str().is_empty() {
                continue;
            }
            let Ok(monitor) = gio::File::for_path(&folder)
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            else {
                continue;
            };
            let weak = self.me.clone();
            monitor.connect_changed(move |_, file, other, _| {
                let named = |f: &gio::File| {
                    f.basename()
                        .and_then(|n| n.to_str().map(str::to_owned))
                        .is_some_and(|n| mine(&n))
                };
                if (named(file) || other.is_some_and(named))
                    && let Some(page) = weak.upgrade()
                {
                    page.reload_soon();
                }
            });
            monitors.push(monitor);
        }
        *self.monitors.borrow_mut() = monitors;
    }

    // ---- showing ------------------------------------------------------------------------------------------------

    fn render(&self) {
        let loaded = self.loaded.borrow();
        let glance = loaded.as_ref().and_then(Loaded::glance);
        let have = glance.is_some();
        self.body.set_visible(have);
        self.empty.set_visible(!have);
        self.spend_label.set_visible(have);
        self.chips.set_visible(have);
        clear(&self.chips);
        clear(&self.due_rows);
        let Some(glance) = glance else {
            for s in [&self.today, &self.left, &self.next] {
                s.figure.set_text("—");
                s.caption.set_text("");
            }
            self.set_amount_class(&self.today.figure, false);
            self.set_amount_class(&self.left.figure, false);
            return;
        };
        let today = loaded.as_ref().map_or_else(Self::today, |l| l.today);
        self.today.figure.set_text(&glance.today_left.to_string());
        self.today
            .caption
            .set_text(&format!("of {} a day", glance.today_budget));
        self.set_amount_class(&self.today.figure, glance.today_left.is_negative());
        self.left.figure.set_text(&glance.left.to_string());
        self.left.caption.set_text(&if glance.days_left == 1 {
            "last day".to_owned()
        } else {
            format!("{} days to go", glance.days_left)
        });
        self.set_amount_class(&self.left.figure, glance.left.is_negative());
        self.next.figure.set_text(&day(glance.next_payday));
        self.next.caption.set_text(&away(today, glance.next_payday));

        if glance.due.is_empty() {
            self.due_title
                .set_text(&format!("Nothing due before {}", day(glance.next_payday)));
        } else {
            self.due_title
                .set_text(&format!("Due before {}", day(glance.next_payday)));
        }
        for due in glance.due.iter().take(MAX_DUE) {
            self.due_rows.append(&due_row(due));
        }
        if glance.due.len() > MAX_DUE {
            let more = glance.due.len() - MAX_DUE;
            self.due_rows
                .append(&label(&format!("and {more} more"), &["island-caption"]));
        }

        for name in loaded
            .iter()
            .flat_map(Loaded::categories)
            .chain([String::new()])
        {
            let shown = if name.is_empty() { "Other" } else { &name };
            let chip = gtk::Button::with_label(shown);
            chip.add_css_class("island-chip");
            chip.set_focusable(false);
            chip.set_tooltip_text(Some(&format!("Log the price as spent on {shown}")));
            let weak = self.me.clone();
            chip.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.log(&name);
                }
            });
            self.chips.append(&chip);
        }
        drop(loaded);
        self.show_answer();
    }

    fn set_amount_class(&self, figure: &gtk::Label, over: bool) {
        if over {
            figure.add_css_class("over");
        } else {
            figure.remove_css_class("over");
        }
    }

    fn show_answer(&self) {
        let typed = self.entry.text();
        if typed.is_empty()
            && let Some(told) = self.told.borrow().clone()
        {
            self.say(&told, true);
            return;
        }
        let (text, good) = answer(self.loaded.borrow().as_ref(), &typed);
        self.say(&text, good);
    }

    /// Writes under the price field, amber when it is bad news.
    fn say(&self, text: &str, good: bool) {
        self.answer.set_text(text);
        if good {
            self.answer.remove_css_class("no");
        } else {
            self.answer.add_css_class("no");
        }
    }

    /// The buttons: the amount in the field was spent today on `category`.
    fn log(&self, category: &str) {
        let Some(amount) = amount_of(&self.entry.text()) else {
            self.say("Type how much first.", false);
            self.entry.grab_focus();
            return;
        };
        let store = Store::open(&self.dir);
        match spend(&store, amount, category, Self::today()) {
            Ok(()) => {
                let on = if category.is_empty() {
                    String::new()
                } else {
                    format!(" on {category}")
                };
                *self.told.borrow_mut() = Some(format!("Spent {amount}{on}."));
                self.entry.set_text("");
                self.reload();
            }
            Err(err) => self.say(&err, false),
        }
    }
}

fn due_row(due: &Due) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.add_css_class("island-bd-row");
    let name = label(&due.name, &["island-bd-name"]);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_hexpand(true);
    let when = label(&day(due.due), &["island-caption"]);
    let amount = label(
        &format!("{}{}", if due.estimate { "~" } else { "" }, due.amount),
        &["island-figure"],
    );
    amount.set_xalign(1.0);
    amount.set_width_chars(8);
    row.append(&name);
    row.append(&when);
    row.append(&amount);
    row
}

impl ModulePage for Page {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        self.widget.set_visible(active);
        if active {
            self.reload();
            self.watch();
            let entry = self.entry.clone();
            glib::idle_add_local_once(move || {
                entry.grab_focus();
            });
        } else {
            for monitor in self.monitors.borrow_mut().drain(..) {
                monitor.cancel();
            }
            *self.loaded.borrow_mut() = None;
            self.told.borrow_mut().take();
            self.entry.set_text("");
            clear(&self.chips);
            clear(&self.due_rows);
        }
    }

    fn on_event(&self, f: Rc<dyn Fn(PageEvent)>) {
        *self.events.borrow_mut() = Some(f);
    }

    fn key(&self, _key: gdk::Key, _mods: gdk::ModifierType) -> bool {
        false
    }

    /// Escape empties the price field first.
    fn escape(&self) -> bool {
        if self.entry.text().is_empty() {
            return false;
        }
        self.entry.set_text("");
        true
    }
}

// ---------------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use autark_finance::plan::{Every, Item, Kind};

    use super::*;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    fn pesos(n: i64) -> Money {
        Money::from_pesos(n)
    }

    fn bill(name: &str, amount: i64, day: u32) -> Item {
        Item {
            name: name.into(),
            kind: Kind::Bill,
            amount: pesos(amount),
            every: Every::Month,
            day: Some(day),
            ..Item::default()
        }
    }

    /// ₱10,000 on the 15th and the 30th, with Phone ₱600 on the 16th (paid), Water ₱400 on the 20th, Internet ₱1,500 on the
    /// 25th, and an electricity bill of about ₱1,200 on the 28th that the meter only estimates. 17 November.
    fn fixture(spends: Vec<Spend>) -> Loaded {
        let mut settings = Settings::default();
        settings.finance.paycheck = pesos(10_000);
        settings.finance.pay_days = vec![15, 30];
        settings.finance.categories = vec!["Food".into(), "Transport".into(), "Load".into()];
        for item in [
            bill("Phone", 600, 16),
            bill("Water", 400, 20),
            bill("Internet", 1500, 25),
        ] {
            settings.finance.put(item).unwrap();
        }
        let paid = Payment {
            item: "Phone".into(),
            period: date(2026, 11, 15),
            date: date(2026, 11, 16),
            amount: pesos(600),
        };
        let electricity = Estimate {
            item: bill("Electricity", 1200, 28),
            confidence: Confidence::Estimate,
        };
        Loaded::new(
            settings,
            vec![paid],
            spends,
            vec![electricity],
            date(2026, 11, 17),
        )
    }

    fn spent(day: u32, amount: i64) -> Spend {
        Spend {
            date: date(2026, 11, day),
            amount: pesos(amount),
            category: "Food".into(),
            note: String::new(),
        }
    }

    #[test]
    fn the_glance_lists_what_is_unpaid_before_the_next_payday_soonest_first() {
        let glance = fixture(vec![]).glance().unwrap();
        let names: Vec<&str> = glance.due.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Water", "Internet", "Electricity"]);
        assert_eq!(glance.next_payday, date(2026, 11, 30));
        assert_eq!(glance.due[0].due, date(2026, 11, 20));
    }

    #[test]
    fn the_electricity_estimate_is_marked_and_a_fixed_bill_is_not() {
        let glance = fixture(vec![]).glance().unwrap();
        let by_name = |name: &str| glance.due.iter().find(|d| d.name == name).unwrap();
        assert!(by_name("Electricity").estimate);
        assert!(!by_name("Water").estimate);
        assert_eq!(by_name("Electricity").amount, pesos(1200));
    }

    #[test]
    fn left_is_the_paycheck_less_everything_due_less_what_was_spent() {
        // 10,000 less 600 + 400 + 1,500 + 1,200 = 6,300; 13 days from the 17th to the 30th.
        let none = fixture(vec![]).glance().unwrap();
        assert_eq!(none.left, pesos(6300));
        assert_eq!(none.days_left, 13);
        let some = fixture(vec![spent(16, 300), spent(17, 185)])
            .glance()
            .unwrap();
        assert_eq!(some.left, pesos(5815));
        // Today's share is what was left before today over the days left; today's spending comes off it.
        assert_eq!(some.today_budget, pesos(6000).split(13));
        assert_eq!(some.today_left, some.today_budget - pesos(185));
    }

    #[test]
    fn with_no_paydays_there_is_no_glance_and_the_answer_says_where_to_set_them() {
        let mut loaded = fixture(vec![]);
        loaded.settings.finance.pay_days.clear();
        assert!(loaded.glance().is_none());
        assert_eq!(
            answer(Some(&loaded), "100").0,
            "Set your paydays in Budget first."
        );
    }

    #[test]
    fn something_that_fits_is_a_yes_with_what_each_day_gets() {
        let (text, fits) = answer(Some(&fixture(vec![])), "1500");
        assert!(fits, "{text}");
        assert!(text.starts_with("Yes. ₱4,800 would be left"), "{text}");
        assert!(text.contains("for 13 days"), "{text}");
    }

    #[test]
    fn something_that_does_not_fit_says_how_far_over_and_the_payday_that_could_take_it() {
        let (text, fits) = answer(Some(&fixture(vec![])), "₱7,000");
        assert!(!fits);
        assert!(
            text.starts_with("Not this payday: ₱700 over the ₱6,300 left."),
            "{text}"
        );
        assert!(text.contains("30 Nov leaves"), "{text}");
    }

    #[test]
    fn the_answer_is_the_one_autark_budget_gives() {
        let loaded = fixture(vec![spent(17, 250)]);
        let direct = loaded.afford(pesos(1500)).unwrap();
        assert_eq!(direct.left, loaded.glance().unwrap().left);
        assert_eq!(answer(Some(&loaded), "1,500.00").0, verdict_line(&direct));
    }

    #[test]
    fn an_empty_or_bad_field_asks_for_a_price() {
        let loaded = fixture(vec![]);
        assert_eq!(
            answer(Some(&loaded), "  ").0,
            "Type a price to see if it fits."
        );
        assert_eq!(answer(Some(&loaded), "abc").0, "That is not an amount.");
        assert_eq!(answer(Some(&loaded), "0").0, "That is not an amount.");
        assert_eq!(amount_of("-5"), None);
        assert_eq!(amount_of("12.50"), Some(Money::from_centavos(1250)));
    }

    #[test]
    fn the_spending_buttons_are_the_plans_without_other_and_at_most_five() {
        let mut loaded = fixture(vec![]);
        assert_eq!(loaded.categories(), ["Food", "Transport", "Load"]);
        loaded.settings.finance.categories = ["A", "Other", " ", "B", "C", "D", "E", "F", "G"]
            .map(String::from)
            .to_vec();
        assert_eq!(loaded.categories(), ["A", "B", "C", "D", "E"]);
    }

    #[test]
    fn a_day_away_is_said_in_words() {
        let today = date(2026, 11, 17);
        assert_eq!(away(today, today), "today");
        assert_eq!(away(today, date(2026, 11, 18)), "tomorrow");
        assert_eq!(away(today, date(2026, 11, 30)), "in 13 days");
    }

    #[test]
    fn spending_is_logged_in_the_store_that_autark_budget_reads() {
        let dir = std::env::temp_dir().join(format!("autark-bar-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // The folder does not exist yet, as on a first run.
        let store = Store::open(dir.join("data"));
        let today = date(2026, 11, 17);
        spend(&store, pesos(120), "Food", today).unwrap();
        spend(&store, Money::from_centavos(5050), "", today).unwrap();
        let logged = store.spending();
        assert_eq!(logged.len(), 2);
        assert_eq!(
            (
                logged[0].amount,
                logged[0].category.as_str(),
                logged[0].date
            ),
            (pesos(120), "Food", today)
        );
        assert_eq!(
            (logged[1].amount, logged[1].category.as_str()),
            (Money::from_centavos(5050), "")
        );
        // And the glance sees it: the payday has ₱170.50 less left.
        let settings = fixture(vec![]).settings;
        let before = Loaded::new(settings.clone(), vec![], vec![], vec![], today)
            .glance()
            .unwrap();
        let after = Loaded::new(settings, vec![], logged, vec![], today)
            .glance()
            .unwrap();
        assert_eq!(before.left - after.left, Money::from_centavos(17_050));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
