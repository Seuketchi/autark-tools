//! What Mail shows when there is something in the way: signing in, no account, accounts that can't be read, a locked
//! keyring, a refused sign-in, no network. `show` is where the rest of the window tells of each; `draw` puts the
//! page for it in the reader, and over the list too when there is nothing to list.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use autark_accounts::model::Account;
use autark_common::theme::{self, Palette};
use autark_common::{kit, motion};
use gtk::glib;
use gtk::prelude::*;

use super::{Mail, NARROW, art, home, ink, list, new_messages, on_accent, sidebar, statusbar};
use crate::backend;
use crate::drafts;
use crate::logic::Trouble;

/// The sign of something to look at, on 24 units.
pub(super) const WARNING: &str = "M12 4L21 19.5L3 19.5ZM12 10L12 14.3M12 16.8L12.01 16.8";
const LOCK: &str = "M8 11V8A4 4 0 0 1 16 8V11M6 11L18 11L18 20L6 20Z";
const LAPTOP: &str = "M5 5.5H19V15.5H5ZM2.5 18.5H21.5";

/// A line picture over the whole sheet, one beside the list, and one beside it in a narrow window: how wide, and how
/// far the accounts stand to each side.
const WIDE: (i32, i32) = (640, 210);
const BESIDE: (i32, i32) = (460, 140);
const TIGHT: (i32, i32) = (340, 80);
/// Where you stand in a picture, where the accounts do, and how high it is.
const YOU_AT: i32 = 56;
const ENDS_AT: i32 = 184;
const HIGH: i32 = 260;

/// How long a light takes along a line, in seconds.
const LIGHT: f64 = 1.6;
/// How long a new letter takes to come in along the line, and how long after one the next sets off.
const FLIGHT: f64 = 0.5;
const APART: f64 = 0.08;
/// How many letters come in at most.
const FLOCK: usize = 5;
/// How long the count of what came stands, the letters' way in included.
const COUNTED: Duration = Duration::from_millis(1600);

/// What is in the way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scene {
    SigningIn,
    NoAccounts,
    AccountsDown,
    Locked,
    Unlocking,
    Offline,
    /// The account, by its number, whose server refused the sign-in.
    SignInAgain(usize),
    /// The network is back and the Inboxes are being asked.
    Returning,
    /// They answered, with this many new messages.
    Returned(usize),
}

pub(super) struct State {
    /// The list's pane, which gives the sheet to a page when there is nothing to list.
    list: gtk::Widget,
    scene: Cell<Option<Scene>>,
    /// The page as last built, and whether over the whole sheet: drawing the reader again keeps it, so what moves on
    /// it goes on.
    built: RefCell<Option<(bool, gtk::Widget)>>,
    /// The accounts being signed in to.
    signing: RefCell<Vec<Account>>,
    /// Set from a press of Unlock until the accounts service answers.
    unlocking: Cell<bool>,
    /// The ids of the accounts whose Inbox did not answer last.
    missed: RefCell<HashSet<String>>,
    /// Why the last read of the accounts failed, to clear it from the status line once one succeeds.
    unread: RefCell<Option<String>>,
}

impl State {
    /// `list` is the pane beside the reader.
    pub(super) fn new(list: &impl IsA<gtk::Widget>) -> Self {
        Self {
            list: list.clone().upcast(),
            scene: Cell::default(),
            built: RefCell::default(),
            signing: RefCell::default(),
            unlocking: Cell::default(),
            missed: RefCell::default(),
            unread: RefCell::default(),
        }
    }
}

/// What has happened with the accounts or their servers.
pub(super) enum Show<'a> {
    /// Every account is being signed in to: which, once the accounts service has said.
    SigningIn(&'a [Account]),
    /// The accounts could not be read: the service isn't running, or the keyring is locked.
    CannotRead(String),
    /// They were read after all: what was said of the failure goes.
    ReadAgain,
    /// The accounts and their folders have all been read afresh.
    Read,
    /// There is no account at all.
    NoAccounts,
    /// Some accounts' folders could not be listed, each said why.
    Problems(&'a [String]),
    /// A check for new mail failed. `by_hand` is the Refresh button's; the timer's says nothing.
    CheckFailed { why: &'a str, by_hand: bool },
    /// A server answered with a folder's messages.
    Reached,
    /// Every Inbox has answered, or said why not; `fresh` messages are new since they last did.
    Listed { fresh: usize },
}

pub(super) fn show(me: &Rc<Mail>, what: Show) {
    match what {
        Show::SigningIn(accounts) => signing_in(me, accounts),
        Show::CannotRead(why) => cannot_read(me, why),
        Show::ReadAgain => read_again(me),
        Show::Read => {
            me.states.missed.borrow_mut().clear();
            set(me, None);
        }
        Show::NoAccounts => {
            // The page says it, once, with the button; the status line has nothing to add.
            no_accounts(me);
            me.say("", false);
        }
        Show::Problems(why) => {
            me.statusbar.retry.set_visible(true);
            statusbar::errors(me, why);
        }
        Show::CheckFailed { why, by_hand } => {
            if by_hand {
                me.say(why, true);
            }
        }
        Show::Reached => {}
        Show::Listed { fresh } => listed(me, fresh),
    }
}

/// The accounts are not the ones the page was drawn with, which names them: it is drawn again.
pub(super) fn accounts_changed(me: &Rc<Mail>) {
    if me.states.scene.get().is_some() {
        redraw(me);
    }
}

/// Shows or puts away the list's pane, for a page that has the whole sheet.
pub(super) fn show_list(me: &Mail, shown: bool) {
    me.states.list.set_visible(shown);
}

/// A folder or a search could not be listed. Whether a page about it is drawn, in place of the list's line.
pub(super) fn folder_failed(me: &Rc<Mail>, _why: &str) -> bool {
    me.states.scene.get().is_some_and(|scene| stands(me, scene))
}

/// Draws the page of what is in the way into the empty reader, and gives it the list's room when there is nothing to
/// list. Whether it did: otherwise Home, the drafts or "Select a message" stand there.
pub(super) fn draw(me: &Rc<Mail>) -> bool {
    let scene = me.states.scene.get().filter(|scene| stands(me, *scene));
    let whole = scene.is_some_and(|scene| takes_sheet(me, scene));
    me.states.list.set_visible(!whole);
    let Some(scene) = scene else { return false };
    let kept = (me.states.built.borrow().as_ref())
        .filter(|(was_whole, _)| *was_whole == whole)
        .map(|(_, page)| page.clone());
    let page = kept.unwrap_or_else(|| {
        let page = page(me, scene, whole);
        *me.states.built.borrow_mut() = Some((whole, page.clone()));
        page
    });
    me.reader.view.append(&page);
    true
}

/// Asks the accounts service to unlock the keyring, then reads the accounts again. One ask at a time: the service
/// asks for the password in a box of its own.
pub(super) fn unlock(me: &Rc<Mail>, button: &gtk::Button) {
    if me.states.unlocking.replace(true) {
        return;
    }
    button.set_sensitive(false);
    let paged = me.states.scene.get() == Some(Scene::Locked);
    if paged {
        set(me, Some(Scene::Unlocking));
        status(me);
    } else {
        me.say("Waiting for you to unlock the keyring…", false);
    }
    let me = me.clone();
    let button = button.clone();
    glib::spawn_future_local(async move {
        let unlocked = blocking::unblock(backend::unlock).await;
        me.states.unlocking.set(false);
        button.set_sensitive(true);
        match unlocked {
            Ok(()) => {
                set(&me, None);
                me.load_accounts();
            }
            Err(why) => {
                if paged {
                    set(&me, Some(Scene::Locked));
                }
                me.say(&why, true);
            }
        }
    });
}

/// The network is back: when Mail stands at "offline", the Inboxes are asked again. Whether it did.
pub(super) fn returning(me: &Rc<Mail>) -> bool {
    if me.states.scene.get() != Some(Scene::Offline) {
        return false;
    }
    if me.listing.borrow().all_open() {
        set(me, Some(Scene::Returning));
    }
    me.refresh(false);
    true
}

/// Whether the page of `scene` belongs in the reader as the window is now.
fn stands(me: &Mail, scene: Scene) -> bool {
    let listing = me.listing.borrow();
    // The drafts and a search have pages of their own.
    if me.drafts_page.showing.get() || !listing.query().is_empty() {
        return false;
    }
    matches!(
        scene,
        Scene::SigningIn | Scene::NoAccounts | Scene::AccountsDown
    ) || listing.all_open()
}

/// Whether there is nothing to list beside the page.
fn takes_sheet(me: &Mail, scene: Scene) -> bool {
    match scene {
        // The shapes of the lines to come stand in the list.
        Scene::SigningIn => false,
        Scene::NoAccounts | Scene::AccountsDown => true,
        // The other accounts' mail may still be on its way: its place is kept.
        Scene::SignInAgain(_) if me.listing.borrow().waiting() => false,
        _ => me.listing.borrow().rows().is_empty(),
    }
}

/// Changes what is in the way, and draws the reader for it.
fn set(me: &Rc<Mail>, scene: Option<Scene>) {
    let was = me.states.scene.replace(scene);
    if was == scene {
        return;
    }
    // The status line said what was wrong: it goes back to how the list stands.
    let said = matches!(
        was,
        Some(Scene::Offline | Scene::SignInAgain(_) | Scene::Locked)
    );
    if scene.is_none() && said && me.listing.borrow().all_open() {
        me.say_all();
    }
    redraw(me);
}

fn redraw(me: &Rc<Mail>) {
    me.states.built.take();
    // An open message stays where it is; the page is there once it is closed.
    if me.open_message.borrow().is_none() {
        me.draw_reader();
    } else {
        me.states.list.set_visible(true);
    }
}

fn signing_in(me: &Rc<Mail>, accounts: &[Account]) {
    me.say("Signing in…", false);
    me.statusbar.retry.set_visible(false);
    // With folders on show there is something to use meanwhile: the status line says enough.
    if sidebar::has_folders(me) {
        return;
    }
    *me.states.signing.borrow_mut() = accounts.to_vec();
    me.states.scene.set(Some(Scene::SigningIn));
    redraw(me);
    list::clear(me);
    list::loading(me);
}

/// Every Inbox has answered: marks the accounts that are shut, and says what is in the way, if anything is.
fn listed(me: &Rc<Mail>, fresh: usize) {
    let failures: Vec<(usize, Trouble)> = {
        let listing = me.listing.borrow();
        // While the keyring's box is up, the page waits for its answer.
        if me.states.unlocking.get() || !listing.all_open() || !listing.query().is_empty() {
            return;
        }
        (listing.failures().into_iter())
            .map(|(index, why)| (index, Trouble::of(why)))
            .collect()
    };
    let numbered = me.numbered();
    let failed = |index: usize| {
        (failures.iter())
            .find(|(at, _)| *at == index)
            .map(|(_, trouble)| *trouble)
    };
    let troubles: Vec<(usize, Option<Trouble>)> = numbered
        .iter()
        .map(|(index, account)| {
            let expired = account.sign_in_expired.then_some(Trouble::SignInRefused);
            (*index, expired.or_else(|| failed(*index)))
        })
        .collect();
    for (index, trouble) in &troubles {
        let why = match trouble {
            Some(Trouble::SignInRefused) => Some("Not signed in"),
            // With its folders on show, a server out of reach for a moment is not worth a mark.
            Some(Trouble::Offline) if !sidebar::lists(me, *index) => Some("Not reached"),
            Some(Trouble::KeyringLocked) if !sidebar::lists(me, *index) => Some("Locked"),
            _ => None,
        };
        sidebar::shut(me, *index, why);
    }

    let missed: HashSet<String> = (numbered.iter())
        .filter(|(index, _)| failed(*index).is_some())
        .map(|(_, account)| account.id.clone())
        .collect();
    let was = me.states.missed.replace(missed.clone());
    // One that answers again but has no folders yet: everything is read afresh, this once.
    let back = numbered.iter().any(|(index, account)| {
        was.contains(&account.id) && !missed.contains(&account.id) && !sidebar::lists(me, *index)
    });
    if back {
        set(me, None);
        return me.load_accounts();
    }

    let scene = in_the_way(&troubles);
    match (me.states.scene.get(), scene) {
        (Some(Scene::Offline | Scene::Returning), None) => returned(me, fresh),
        // Its own time ends it.
        (Some(Scene::Returned(_)), None) => {}
        _ => set(me, scene),
    }
    status(me);
}

/// What stands in the way of the mail, from what each account's Inbox answered. A refused sign-in is one account's
/// own and is said at once; the keyring and the network only once they keep every account out.
fn in_the_way(accounts: &[(usize, Option<Trouble>)]) -> Option<Scene> {
    let refused = (accounts.iter()).find(|(_, t)| *t == Some(Trouble::SignInRefused));
    if let Some((index, _)) = refused {
        return Some(Scene::SignInAgain(*index));
    }
    let all = |wanted| !accounts.is_empty() && accounts.iter().all(|(_, t)| *t == Some(wanted));
    if all(Trouble::KeyringLocked) {
        Some(Scene::Locked)
    } else if all(Trouble::Offline) {
        Some(Scene::Offline)
    } else {
        None
    }
}

/// The mail is back after being offline: the count of what came stands for a moment, then Home.
fn returned(me: &Rc<Mail>, fresh: usize) {
    if fresh > 0 {
        me.say(&new_messages(fresh), false);
    }
    // With motion off the count in the status line is all of it.
    if fresh == 0 || !motion::enabled() {
        set(me, None);
        if fresh > 0 {
            me.say(&new_messages(fresh), false);
        }
        return;
    }
    set(me, Some(Scene::Returned(fresh)));
    let weak = Rc::downgrade(me);
    glib::timeout_add_local_once(COUNTED, move || {
        if let Some(me) = weak.upgrade()
            && me.states.scene.get() == Some(Scene::Returned(fresh))
        {
            set(&me, None);
        }
    });
}

/// The status line of what is in the way, with what the servers said as its tooltip.
fn status(me: &Mail) {
    let line = match me.states.scene.get() {
        Some(Scene::Offline) => "Offline".to_owned(),
        Some(Scene::SignInAgain(index)) => {
            format!("{} didn’t accept the sign-in", name_of(me, index))
        }
        Some(Scene::Locked) => "The keyring is locked.".to_owned(),
        Some(Scene::Unlocking) => {
            return me.say("Waiting for you to unlock the keyring…", false);
        }
        _ => return,
    };
    let raw: Vec<String> = (me.listing.borrow().failures().iter())
        .map(|(_, why)| why.to_string())
        .collect();
    statusbar::say_with_sign(me, WARNING, &line);
    if !raw.is_empty() {
        me.statusbar.status.set_tooltip_text(Some(&raw.join("\n")));
    }
    me.statusbar.retry.set_visible(false);
}

fn name_of(me: &Mail, index: usize) -> String {
    (me.accounts.borrow().get(index))
        .map(|account| account.name.clone())
        .unwrap_or_default()
}

fn cannot_read(me: &Rc<Mail>, why: String) {
    me.statusbar.retry.set_visible(true);
    me.say(&why, true);
    // With nothing listed, the page says it; otherwise what is listed stays and the status line says it.
    if sidebar::is_empty(me) {
        let scene = match Trouble::of(&why) {
            Trouble::AccountsDown => Some(Scene::AccountsDown),
            Trouble::KeyringLocked => Some(Scene::Locked),
            _ => None,
        };
        me.states.list.set_visible(true);
        list::clear(me);
        set(me, scene);
        if scene.is_some() {
            me.statusbar.retry.set_visible(false);
            me.statusbar.unlock.set_visible(false);
        }
    }
    *me.states.unread.borrow_mut() = Some(why);
}

/// Takes a failed read off the status line, unless something newer is said there.
fn read_again(me: &Mail) {
    if let Some(why) = me.states.unread.take()
        && me
            .statusbar
            .status
            .tooltip_text()
            .is_some_and(|said| said == why)
    {
        me.statusbar.retry.set_visible(false);
        me.say("", false);
    }
}

/// With no account there is nothing to read or write: the page says so, with the button that adds one.
fn no_accounts(me: &Rc<Mail>) {
    me.list.view.remove_all();
    for button in &me.new_buttons {
        button.set_sensitive(false);
    }
    me.search.entry.set_sensitive(false);
    set(me, Some(Scene::NoAccounts));
}

/// Accounts are added and signed in to in Settings; `follow_accounts` brings the change here.
fn open_settings() {
    autark_common::launch::run_later("mail", &["autark-settings", "accounts"]);
}

fn warning(palette: &Palette) -> &str {
    &palette.warning
}
fn danger(palette: &Palette) -> &str {
    &palette.danger
}
fn on_danger(palette: &Palette) -> &str {
    &palette.on_danger
}
fn red(palette: &Palette) -> &str {
    &palette.sys_red
}
fn blue(palette: &Palette) -> &str {
    &palette.sys_blue
}
fn teal(palette: &Palette) -> &str {
    &palette.sys_teal
}
fn indigo(palette: &Palette) -> &str {
    &palette.sys_indigo
}
fn purple(palette: &Palette) -> &str {
    &palette.sys_purple
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .max_width_chars(48)
        .build();
    label.add_css_class(class);
    label
}

/// A button called `words`, after `sign` if there is one, that does `press`.
fn button(
    words: &str,
    sign: Option<&'static str>,
    primary: bool,
    me: &Rc<Mail>,
    press: impl Fn(&Rc<Mail>, &gtk::Button) + 'static,
) -> gtk::Button {
    let button = match sign {
        Some(sign) => {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            content.append(&kit::sign(sign, 16, if primary { on_accent } else { ink }));
            content.append(&gtk::Label::new(Some(words)));
            gtk::Button::builder().child(&content).build()
        }
        None => gtk::Button::with_label(words),
    };
    if primary {
        button.add_css_class("primary");
    }
    button.set_valign(gtk::Align::Center);
    // Weak: the window holds the button.
    let weak = Rc::downgrade(me);
    button.connect_clicked(move |button| {
        if let Some(me) = weak.upgrade() {
            press(&me, button);
        }
    });
    button
}

fn try_again(me: &Rc<Mail>, primary: bool) -> gtk::Button {
    button("Try again", None, primary, me, |me, _| {
        if !returning(me) {
            me.load_accounts();
        }
    })
}

/// The page of `scene`: the picture of you and your accounts, and what there is to do about it.
fn page(me: &Rc<Mail>, scene: Scene, whole: bool) -> gtk::Widget {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.add_css_class("states-page");
    let title = match scene {
        Scene::SigningIn => Some("Signing in…"),
        Scene::NoAccounts => Some("No mail accounts yet"),
        Scene::AccountsDown => Some("Accounts isn’t running."),
        Scene::Locked => Some("The keyring is locked."),
        Scene::Unlocking => Some("Waiting for you to unlock the keyring…"),
        Scene::Offline if whole => Some("You’re offline"),
        _ => None,
    };
    if let Some(title) = title {
        content.append(&label(title, "title"));
    }
    let picture = picture(me, scene, whole);
    picture.set_vexpand(true);
    picture.set_valign(gtk::Align::Center);
    content.append(&picture);
    if let Scene::Returned(count) = scene {
        content.append(&label(&new_messages(count), "title"));
    }
    let card = kit::picture(0);
    card.set_vexpand(true);
    card.add_overlay(&content);
    card.set_measure_overlay(&content, true);

    let column = gtk::Box::new(gtk::Orientation::Vertical, 16);
    column.append(&card);
    match scene {
        Scene::SigningIn => column.append(&cards(me)),
        Scene::NoAccounts => {
            let add = button("Add account", None, true, me, |_, _| open_settings());
            under(&column, "Add an account to read and send mail here.", &[add]);
        }
        Scene::AccountsDown => under(
            &column,
            "Mail asks it which accounts you have. Your mail is safe.",
            &[try_again(me, true)],
        ),
        Scene::Locked => {
            let unlock = button("Unlock", Some(LOCK), true, me, unlock);
            under(
                &column,
                "Your passwords are kept in it, so Mail can’t sign in until it is open.",
                &[try_again(me, false), unlock],
            );
        }
        Scene::Unlocking => {
            let unlock = button("Unlock", Some(LOCK), true, me, |_, _| {});
            unlock.set_sensitive(false);
            under(
                &column,
                "Type your password in the box that has opened.",
                &[unlock],
            );
        }
        Scene::Offline if whole => under(
            &column,
            "Your mail stays on its servers, so there is nothing to list until you are back online.",
            &[try_again(me, true)],
        ),
        Scene::Offline => column.append(&notice(
            "warn",
            warning,
            "You’re offline",
            "The list stays as it was, and new mail is looked for every minute. What you write is kept under \
             Unsent drafts.",
            &try_again(me, false),
        )),
        Scene::SignInAgain(index) => {
            let again = button("Sign in again…", None, true, me, |_, _| open_settings());
            let others: Vec<String> = (me.numbered().into_iter())
                .filter(|(at, account)| *at != index && !account.sign_in_expired)
                .map(|(_, account)| account.name)
                .collect();
            let detail = match others.as_slice() {
                [] => "Nothing new comes from it until you do.".to_owned(),
                [one] => format!("Nothing new comes from it until you do. {one} goes on as before."),
                [some @ .., last] => format!(
                    "Nothing new comes from it until you do. {} and {last} go on as before.",
                    some.join(", ")
                ),
            };
            let head = format!("{} needs you to sign in again", name_of(me, index));
            column.append(&notice("danger", danger, &head, &detail, &again));
        }
        Scene::Returning | Scene::Returned(_) => {}
    }
    let page = gtk::ScrolledWindow::builder()
        .child(&column)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    page.add_css_class("states");
    page.upcast()
}

/// What a page over the whole sheet says and offers under its picture.
fn under(column: &gtk::Box, words: &str, buttons: &[gtk::Button]) {
    column.append(&label(words, "caption"));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_halign(gtk::Align::Center);
    for button in buttons {
        row.append(button);
    }
    column.append(&row);
}

/// What is wrong and what to do about it, under the picture that stands beside the list.
fn notice(
    class: &str,
    colour: fn(&Palette) -> &str,
    title: &str,
    detail: &str,
    button: &gtk::Button,
) -> gtk::Box {
    let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
    words.set_hexpand(true);
    for (text, class) in [(title, "notice-title"), (detail, "notice-detail")] {
        let line = label(text, class);
        line.set_xalign(0.0);
        line.set_justify(gtk::Justification::Left);
        // Wraps in what room there is, rather than asking for more.
        line.set_width_chars(16);
        words.append(&line);
    }
    let notice = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    notice.add_css_class("notice");
    notice.add_css_class(class);
    notice.append(&kit::sign(WARNING, 20, colour));
    notice.append(&words);
    notice.append(button);
    notice
}

/// A card for each account being signed in to, and one for the unsent drafts when there are any.
fn cards(me: &Mail) -> gtk::FlowBox {
    let drafts = drafts::load(&drafts::dir()).len();
    let accounts = me.states.signing.borrow();
    let across = accounts.len() + usize::from(drafts > 0);
    let row = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .max_children_per_line(across.max(1) as u32)
        .column_spacing(16)
        .row_spacing(16)
        .homogeneous(true)
        .build();
    let add = |name: &str, colour: fn(&Palette) -> &str, sign, said: &str| {
        let (card, line) = home::account_card(name, colour, sign);
        line.set_text(said);
        // They say how it stands; there is nothing to open yet.
        card.set_can_target(false);
        card.set_focusable(false);
        row.append(&card);
    };
    let colours: [fn(&Palette) -> &str; 4] = [red, blue, teal, indigo];
    for (at, account) in accounts.iter().enumerate() {
        let colour = colours[at % colours.len()];
        add(&account.name, colour, art::ACCOUNT, "Signing in…");
    }
    if drafts > 0 {
        let waiting = format!("{drafts} to finish");
        add("Unsent drafts", purple, sidebar::UNSENT.1, &waiting);
    }
    row
}

/// One end of a line picture.
struct End {
    name: String,
    under: String,
    sign: &'static str,
    node: art::Node,
    way: art::Way,
    /// Its sign-in was refused.
    refused: bool,
}

/// Where `count` places stand, spread `reach` to each side of `centre`.
fn spread(count: usize, centre: i32, reach: i32) -> Vec<i32> {
    match count {
        0 => Vec::new(),
        1 => vec![centre],
        _ => (0..count as i32)
            .map(|at| centre - reach + 2 * reach * at / (count as i32 - 1))
            .collect(),
    }
}

/// The ends of the picture of `scene`, the account in trouble first, as many as there is room for.
fn ends(me: &Mail, scene: Scene, whole: bool) -> Vec<End> {
    use art::{Node, Way};
    let end = |name: &str, sign, node, way| End {
        name: name.to_owned(),
        under: String::new(),
        sign,
        node,
        way,
        refused: false,
    };
    let mut accounts: Vec<(Option<usize>, Account)> = if scene == Scene::SigningIn {
        let signing = me.states.signing.borrow();
        signing.iter().map(|a| (None, a.clone())).collect()
    } else {
        let numbered = me.numbered();
        numbered.into_iter().map(|(at, a)| (Some(at), a)).collect()
    };
    match scene {
        Scene::NoAccounts => {
            return vec![
                end("", art::PLUS, Node::Slot, Way::Off),
                end("", art::PLUS, Node::Slot, Way::Off),
            ];
        }
        Scene::AccountsDown => return vec![end("Accounts", LAPTOP, Node::Off, Way::Broken)],
        Scene::SignInAgain(index) => accounts.sort_by_key(|(at, _)| *at != Some(index)),
        // Read with the keyring locked, the accounts are not known at all.
        Scene::Locked | Scene::Unlocking if accounts.is_empty() => {
            return vec![end("Accounts", art::ACCOUNT, Node::Off, Way::Off)];
        }
        _ => {}
    }
    accounts.truncate(if whole { 4 } else { 2 });
    let named = accounts.len() <= 2;
    accounts
        .into_iter()
        .map(|(at, account)| {
            let refused = match scene {
                Scene::SignInAgain(index) => at == Some(index) || account.sign_in_expired,
                _ => false,
            };
            let (node, way) = match scene {
                Scene::SigningIn | Scene::Returning => (Node::On, Way::Dotted),
                Scene::Unlocking => (Node::Off, Way::Dotted),
                Scene::Locked => (Node::Off, Way::Off),
                Scene::Offline => (Node::On, Way::Broken),
                _ if refused => (Node::Bad, Way::Broken),
                _ => (Node::On, Way::Whole),
            };
            End {
                under: if named { account.email } else { String::new() },
                refused,
                ..end(&account.name, art::ACCOUNT, node, way)
            }
        })
        .collect()
}

/// A small disc with a sign, laid over a corner of a face or an account.
fn badge(sign: &'static str, colour: fn(&Palette) -> &str, class: Option<&str>) -> gtk::Box {
    let badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    badge.add_css_class("badge");
    if let Some(class) = class {
        badge.add_css_class(class);
    }
    badge.set_size_request(30, 30);
    let sign = kit::sign(sign, 16, colour);
    sign.set_hexpand(true);
    badge.append(&sign);
    badge
}

/// The picture: you over your accounts, each way to them standing as the scene has it. Where a way is being tried, a
/// light goes along it; when new letters have come, they fly in.
fn picture(me: &Mail, scene: Scene, whole: bool) -> gtk::Box {
    let (width, reach) = match me.window.width() {
        _ if whole => WIDE,
        // Nought before the window is first shown, which it is at its full size.
        1..NARROW => TIGHT,
        _ => BESIDE,
    };
    let centre = width / 2;
    let ends = ends(me, scene, whole);
    // With one thing to reach, it stands beside you rather than under.
    let beside = scene == Scene::AccountsDown;
    let you_at = if beside {
        (centre - 150, YOU_AT + 20)
    } else {
        (centre, YOU_AT)
    };
    let at: Vec<(i32, i32)> = if beside {
        vec![(centre + 150, YOU_AT + 20)]
    } else {
        let across = spread(ends.len(), centre, reach);
        across.into_iter().map(|x| (x, ENDS_AT)).collect()
    };

    let email = if scene == Scene::SigningIn {
        me.states.signing.borrow().first().map(|a| a.email.clone())
    } else {
        me.numbered().into_iter().next().map(|(_, a)| a.email)
    };
    let who = (email.as_deref())
        .and_then(|email| email.split('@').next())
        .unwrap_or("You");
    let colour = kit::face_colour(email.as_deref().unwrap_or(who), theme::MAIL_FACES);
    let you = art::Place {
        at: you_at,
        drawing: kit::face(&kit::initials(who), colour, 88).upcast(),
        size: 88,
        name: String::new(),
        under: String::new(),
    };
    let moving = |way| way == art::Way::Dotted;
    let dotted: Vec<usize> = (ends.iter().enumerate())
        .filter(|(_, end)| moving(end.way))
        .map(|(number, _)| number)
        .collect();
    let refused: Vec<(i32, i32)> = (ends.iter().zip(&at))
        .filter(|(end, _)| end.refused)
        .map(|(_, at)| *at)
        .collect();
    let places = (ends.into_iter().zip(&at))
        .map(|(end, at)| {
            let place = art::Place {
                at: *at,
                drawing: art::node(end.node, end.sign, 64).upcast(),
                size: 64,
                name: end.name,
                under: end.under,
            };
            // A light on a way being tried, and on one that answers beside one that is refused.
            let lit = end.way == art::Way::Dotted
                || end.way == art::Way::Whole && matches!(scene, Scene::SignInAgain(_));
            (place, end.way, lit.then_some(0.45))
        })
        .collect();
    let line = art::line(width, HIGH, you, places);
    if matches!(scene, Scene::Locked | Scene::Unlocking) {
        let lock = badge(LOCK, ink, None);
        line.widget
            .put(&lock, f64::from(you_at.0 + 16), f64::from(you_at.1 + 16));
    }
    for (x, y) in refused {
        let warn = badge(WARNING, on_danger, Some("danger"));
        line.widget.put(&warn, f64::from(x + 8), f64::from(y + 8));
    }

    let picture = gtk::Box::new(gtk::Orientation::Vertical, 0);
    picture.set_halign(gtk::Align::Center);
    picture.append(&line.widget);
    if !dotted.is_empty() {
        // On the box, not the line's own widget, which the step holds.
        kit::animate(&picture, move |seconds| {
            for number in &dotted {
                let way = art::Way::Dotted;
                line.set(*number, way, Some((seconds / LIGHT).fract()));
            }
            true
        });
    } else if let Scene::Returned(count) = scene
        && !at.is_empty()
    {
        fly_in(&picture, &line.widget, count.min(FLOCK), &at, you_at);
    }
    picture
}

/// New letters come along the lines, one after another, from the accounts to you.
fn fly_in(
    picture: &gtk::Box,
    stage: &gtk::Fixed,
    count: usize,
    from: &[(i32, i32)],
    to: (i32, i32),
) {
    const WIDTH: i32 = 56;
    let corner = |(x, y): (i32, i32)| {
        let half = (WIDTH / 2, art::envelope_height(WIDTH) / 2);
        (f64::from(x - half.0), f64::from(y - half.1))
    };
    let to = corner(to);
    let letters: Vec<(art::Letter, (f64, f64))> = (0..count)
        .map(|number| {
            let letter = art::envelope(WIDTH, None);
            letter.widget.set_visible(false);
            let start = corner(from[number % from.len()]);
            stage.put(&letter.widget, start.0, start.1);
            (letter, start)
        })
        .collect();
    let stage = stage.downgrade();
    kit::animate(picture, move |seconds| {
        let Some(stage) = stage.upgrade() else {
            return false;
        };
        let mut flying = false;
        for (number, (letter, start)) in letters.iter().enumerate() {
            let part = (seconds - APART * number as f64) / FLIGHT;
            flying |= part < 1.0;
            letter.widget.set_visible((0.0..1.0).contains(&part));
            let way = motion::ease(part);
            stage.move_(
                &letter.widget,
                start.0 + (to.0 - start.0) * way,
                start.1 + (to.1 - start.1) * way,
            );
        }
        flying
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_said_at_once_and_the_rest_once_no_account_gets_through() {
        use Trouble::{KeyringLocked, Offline, Other, SignInRefused};
        for (answers, stands) in [
            (&[None, None][..], None),
            (&[], None),
            (&[Some(Offline), None], None),
            (&[Some(Offline), Some(Offline)], Some(Scene::Offline)),
            (&[Some(KeyringLocked)], Some(Scene::Locked)),
            (&[Some(KeyringLocked), Some(Offline)], None),
            (&[Some(Other), Some(Other)], None),
            (&[None, Some(SignInRefused)], Some(Scene::SignInAgain(1))),
            (
                &[Some(Offline), Some(SignInRefused)],
                Some(Scene::SignInAgain(1)),
            ),
        ] {
            let accounts: Vec<(usize, Option<Trouble>)> =
                answers.iter().copied().enumerate().collect();
            assert_eq!(in_the_way(&accounts), stands, "{answers:?}");
        }
    }

    #[test]
    fn the_accounts_stand_evenly_about_the_middle() {
        assert_eq!(spread(0, 200, 100), Vec::<i32>::new());
        assert_eq!(spread(1, 200, 100), vec![200]);
        assert_eq!(spread(2, 200, 100), vec![100, 300]);
        assert_eq!(spread(4, 320, 210), vec![110, 250, 390, 530]);
    }
}
