//! Accounts: the Google, Microsoft, other mail and Manor accounts that Mail, Contacts and the manor widgets share.
//! The pane only talks to autark-accounts (`org.autark.Accounts1`), which keeps the passwords and tokens in the
//! keyring. What is typed here goes there and nowhere else: it is never logged, saved or shown again.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use autark_accounts::client::AccountsProxy;
use autark_accounts::model::{self, Account, Auth};
use autark_accounts::secrets;
use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;
use zeroize::Zeroizing;

use super::users;
use crate::{bus, privileged, ui};

/// Whether the Manor form's Test button is on: it asks autark-manor's `Test`. Off, the form says it can't test.
mod picture;

const MANOR_CAN_TEST: bool = true;

struct Accounts {
    connection: RefCell<Option<zbus::Connection>>,
    status: gtk::Label,
    picture: picture::Picture,
    /// What is wrong, each in a card of its own.
    notices: gtk::Box,
    list: gtk::Box,
    /// The list's heading line and the note under it, which make way for the empty card.
    add: gtk::Button,
    listed: gtk::Box,
    empty: gtk::Box,
    state: RefCell<State>,
}

/// What the pane was last told.
#[derive(Default)]
struct State {
    /// None until the first read.
    accounts: Option<Result<Vec<Account>, String>>,
    locked: bool,
    /// Browser sign-ins not back yet: the provider and what it is called.
    waiting: Vec<(&'static str, &'static str)>,
    /// The last browser sign-in that failed, and why.
    failed: Option<(&'static str, &'static str, String)>,
}

pub fn build() -> gtk::Widget {
    build_on(None)
}

fn build_on(connection: Option<zbus::Connection>) -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Accounts", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_visible(false);
    let pictured = picture::Picture::new();
    column.append(&pictured.frame);
    let notices = gtk::Box::new(gtk::Orientation::Vertical, 10);
    notices.set_visible(false);
    column.append(&notices);

    let list = ui::group();
    let listed = gtk::Box::new(gtk::Orientation::Vertical, 10);
    listed.append(&list);
    listed.append(&ui::note(SIGN_IN_ONCE));
    let add = ui::button("Add account…", |_| {});
    let empty = ui::group();
    empty.add_css_class("accounts-empty");
    empty.set_spacing(12);
    empty.set_visible(false);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&listed);
    body.append(&empty);
    column.append(&users::headed("Your accounts", &add, &body));
    column.append(&users::section(&status));

    let pane = Rc::new(Accounts {
        connection: RefCell::new(connection),
        status: status.clone(),
        picture: pictured,
        notices,
        list,
        add: add.clone(),
        listed,
        empty: empty.clone(),
        state: RefCell::default(),
    });
    let title = gtk::Label::new(Some("No accounts yet."));
    title.add_css_class("empty-title");
    empty.append(&title);
    let why = ui::note(SIGN_IN_ONCE);
    why.set_xalign(0.5);
    why.set_justify(gtk::Justification::Center);
    empty.append(&why);
    let first = ui::button("Add account…", |_| {});
    first.add_css_class("suggested");
    first.set_halign(gtk::Align::Center);
    empty.append(&first);
    for add in [add, first] {
        add.set_widget_name("accounts:add");
        let pane = Rc::downgrade(&pane);
        add.connect_clicked(move |_| {
            if let Some(pane) = pane.upgrade() {
                pane.choose();
            }
        });
    }
    pane.render();
    ui::status_at_top(&column, &status);
    // A change made by another program shows while the pane is open.
    glib::spawn_future_local(follow(Rc::downgrade(&pane)));
    // The pane is kept (see `KEPT`), so it reads the list again each time it is shown.
    page.connect_map(move |_| pane.refresh());
    page.upcast()
}

const SIGN_IN_ONCE: &str =
    "Sign in once for Mail, Contacts and the manor. Passwords and tokens are kept in your keyring.";

/// Reads the pane again once it listens (a change just before that is not missed), and then each time the accounts
/// service says its accounts changed.
async fn follow(pane: Weak<Accounts>) {
    let Some(first) = pane.upgrade() else { return };
    let changes = match first.proxy().await {
        Ok(proxy) => proxy.receive_accounts_changed().await.map_err(said),
        Err(why) => Err(why),
    };
    drop(first);
    let mut changes = match changes {
        Ok(changes) => changes,
        Err(why) => return eprintln!("settings: accounts: not following changes: {why}"),
    };
    loop {
        let Some(pane) = pane.upgrade() else { return };
        pane.refresh();
        drop(pane);
        if changes.next().await.is_none() {
            return;
        }
    }
}

impl Accounts {
    async fn connection(&self) -> Result<zbus::Connection, String> {
        if let Some(connection) = self.connection.borrow().clone() {
            return Ok(connection);
        }
        let connection = bus::session()
            .await
            .map_err(|_| "Can't reach the desktop's message bus.".to_owned())?;
        *self.connection.borrow_mut() = Some(connection.clone());
        Ok(connection)
    }

    async fn proxy(&self) -> Result<AccountsProxy<'static>, String> {
        AccountsProxy::new(&self.connection().await?)
            .await
            .map_err(said)
    }

    async fn accounts(&self) -> Result<Vec<Account>, String> {
        let list = self.proxy().await?.list().await.map_err(said)?;
        serde_json::from_str(&list)
            .map_err(|_| "Accounts sent a list that can't be read.".to_owned())
    }

    /// Shows a failure's message at the top, or clears it.
    fn say(&self, text: Option<&str>) {
        self.status.set_label(text.unwrap_or(""));
        self.status.set_visible(text.is_some());
    }

    /// A failure, as "<what didn't happen> <why>"; a locked keyring also brings up Unlock.
    fn failed(self: &Rc<Self>, what: &str, why: &str) {
        if why == LOCKED {
            self.state.borrow_mut().locked = true;
            self.render();
        }
        self.say(Some(&format!("{what} {why}")));
    }

    /// Reads the accounts and the keyring's state again.
    fn refresh(self: &Rc<Self>) {
        let pane = self.clone();
        glib::spawn_future_local(async move {
            let accounts = pane.accounts().await;
            let secret = accounts
                .as_ref()
                .is_ok_and(|all| all.iter().any(|account| account.auth != Auth::Anonymous));
            pane.state.borrow_mut().accounts = Some(accounts);
            pane.render();
            let locked = match pane.connection().await {
                Ok(connection) if secret => keyring_locked(&connection).await,
                _ => Some(false),
            };
            // A keyring that can't be asked leaves what a failed call last showed.
            if let Some(locked) = locked
                && pane.state.borrow().locked != locked
            {
                pane.state.borrow_mut().locked = locked;
                pane.render();
            }
        });
    }

    /// Draws the picture, the notices and the list from what the pane was last told.
    fn render(self: &Rc<Self>) {
        let state = self.state.borrow();
        let none = Vec::new();
        let accounts = match &state.accounts {
            Some(Ok(accounts)) => accounts,
            _ => &none,
        };
        let failed = state
            .failed
            .as_ref()
            .map(|&(provider, label, _)| (provider, label));
        self.picture.show(
            picture::nodes(accounts, &state.waiting, failed),
            state.locked,
        );
        let empty = matches!(&state.accounts, Some(Ok(accounts)) if accounts.is_empty())
            && state.waiting.is_empty();
        self.empty.set_visible(empty);
        self.listed.set_visible(!empty);
        self.add.set_visible(!empty);
        ui::rebuild_keeping_focus(&[&self.notices, &self.list], || {
            ui::clear(&self.notices);
            self.warn(&state, accounts);
            self.notices
                .set_visible(self.notices.first_child().is_some());
            ui::clear(&self.list);
            // Signed in already or not: what the browser is open for has a row.
            let renewing = |provider: &str| {
                accounts
                    .iter()
                    .any(|account| account.sign_in_expired && account.provider == provider)
            };
            for &(provider, label) in &state.waiting {
                if !renewing(provider) {
                    let nothing = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                    let row = ui::row(label, Some(&waiting_for(label)), &nothing);
                    signed(&row, provider);
                    row.add_css_class("found");
                    self.list.append(&row);
                }
            }
            if let Some(Err(why)) = &state.accounts {
                self.list.append(&line(why));
            }
            for account in accounts {
                let waiting = account.sign_in_expired
                    && state
                        .waiting
                        .iter()
                        .any(|(provider, _)| *provider == account.provider);
                self.list.append(&self.row(account, waiting));
            }
            self.list.set_sensitive(!state.locked);
            // Before the first read there is no card to show.
            self.list.set_visible(self.list.first_child().is_some());
        });
    }

    /// The cards for what is wrong: a locked keyring, a sign-in that ran out, one that failed.
    fn warn(self: &Rc<Self>, state: &State, accounts: &[Account]) {
        if state.locked {
            let unlock = self.again("Unlock", |pane| pane.unlock());
            unlock.add_css_class("suggested");
            unlock.set_widget_name("accounts:unlock");
            ui::name(&unlock, "Unlock the keyring");
            self.notices.append(&ui::notice(
                "The keyring is locked",
                Some("Apps can't sign in until it is unlocked."),
                Some(&unlock),
            ));
        }
        for account in accounts.iter().filter(|account| account.sign_in_expired) {
            if state
                .waiting
                .iter()
                .any(|(provider, _)| *provider == account.provider)
            {
                continue;
            }
            let provider = provider_name(account);
            let button = oauth_provider(&account.provider).map(|(id, label)| {
                let again = self.again("Sign in again…", move |pane| pane.sign_in(id, label));
                again.add_css_class("suggested");
                again.set_widget_name(&format!("accounts:again:{}", account.id));
                again
            });
            let lost = match used_for(account) {
                "Mail and contacts" => "Mail and Contacts get",
                "Mail" => "Mail gets",
                "Contacts" => "Contacts gets",
                _ => "Apps get",
            };
            self.notices.append(&red(ui::notice(
                &format!("{provider} needs you to sign in again"),
                Some(&format!("{lost} nothing new from it until you do.")),
                button.as_ref(),
            )));
        }
        if let Some((provider, label, why)) = &state.failed {
            let (provider, label) = (*provider, *label);
            let retry = self.again("Sign in…", move |pane| pane.sign_in(provider, label));
            retry.set_widget_name("accounts:retry");
            self.notices.append(&red(ui::notice(
                &format!("The {label} account wasn't added."),
                Some(why),
                Some(&retry),
            )));
        }
    }

    /// A button that has the pane do something.
    fn again(self: &Rc<Self>, words: &str, act: impl Fn(&Rc<Self>) + 'static) -> gtk::Button {
        let pane = Rc::downgrade(self);
        ui::button(words, move |_| {
            if let Some(pane) = pane.upgrade() {
                act(&pane);
            }
        })
    }

    fn row(self: &Rc<Self>, account: &Account, waiting: bool) -> gtk::Box {
        let (provider, address) = (provider_name(account), address(account).to_owned());
        let remove = ui::button("Remove…", {
            let (pane, account) = (Rc::downgrade(self), account.clone());
            move |button| {
                let (pane, account) = (pane.clone(), account.clone());
                let (title, body) = removal(&account);
                privileged::confirm(button, &title, &body, "Remove", move || {
                    if let Some(pane) = pane.upgrade() {
                        pane.remove(account);
                    }
                });
            }
        });
        remove.set_widget_name(&format!("remove:{}", account.id));
        ui::name(
            &remove,
            &format!("Remove the {} {address}", account_noun(account)),
        );
        remove.set_visible(!waiting);
        let note = if waiting {
            waiting_for(provider)
        } else {
            format!("{address} · {}", used_for(account))
        };
        let row = ui::row(provider, Some(&note), &remove);
        signed(&row, &account.provider);
        if account.sign_in_expired {
            row.add_css_class("found");
        }
        row
    }

    fn remove(self: &Rc<Self>, account: Account) {
        self.say(None);
        let pane = self.clone();
        glib::spawn_future_local(async move {
            let done = match pane.proxy().await {
                Ok(proxy) => proxy.remove(&account.id).await.map_err(said),
                Err(why) => Err(why),
            };
            if let Err(why) = done {
                pane.failed(&format!("{} wasn't removed.", address(&account)), &why);
            }
            pane.refresh();
        });
    }

    fn unlock(self: &Rc<Self>) {
        self.say(None);
        let pane = self.clone();
        glib::spawn_future_local(async move {
            let done = match pane.proxy().await {
                Ok(proxy) => proxy.unlock().await.map_err(said),
                Err(why) => Err(why),
            };
            match done {
                Ok(()) => {
                    pane.state.borrow_mut().locked = false;
                    pane.render();
                }
                Err(why) => pane.say(Some(&why)),
            }
            pane.refresh();
        });
    }

    /// The four kinds of account to add.
    fn choose(self: &Rc<Self>) {
        let (window, column) = dialog(self.list.root(), "Add an account");
        let group = gtk::Box::new(gtk::Orientation::Vertical, 4);
        for (id, label, note, action) in [
            (
                "google",
                "Google",
                "Mail and contacts. You sign in in your browser.",
                "Sign in…",
            ),
            (
                "outlook",
                "Microsoft",
                "Outlook, Hotmail and Microsoft 365 mail. You sign in in your browser.",
                "Sign in…",
            ),
            (
                "other",
                "Other mail",
                "iCloud, Fastmail, Yahoo or another mail server.",
                "Set up…",
            ),
            (
                "manor",
                "Manor",
                "Your home wall's calendar, chores and power.",
                "Set up…",
            ),
        ] {
            let button = ui::button(action, {
                let (pane, window) = (Rc::downgrade(self), window.downgrade());
                move |_| {
                    let (Some(pane), Some(window)) = (pane.upgrade(), window.upgrade()) else {
                        return;
                    };
                    window.close();
                    match id {
                        "other" => pane.other_mail(),
                        "manor" => pane.manor(),
                        _ => pane.sign_in(id, label),
                    }
                }
            });
            button.set_widget_name(&format!("add:{id}"));
            ui::name(&button, &format!("Add a {label} account"));
            let row = ui::row(label, Some(note), &button);
            signed(&row, if id == "other" { "generic" } else { id });
            group.append(&row);
        }
        column.append(&group);
        let buttons = buttons();
        buttons.append(&cancel(&window));
        column.append(&buttons);
        window.present();
    }

    /// Signs in to Google or Microsoft in the browser; the service waits for it to come back.
    fn sign_in(self: &Rc<Self>, provider: &'static str, label: &'static str) {
        self.say(None);
        {
            let mut state = self.state.borrow_mut();
            state.waiting.push((provider, label));
            state.failed = None;
        }
        self.render();
        let pane = self.clone();
        glib::spawn_future_local(async move {
            let done = match pane.proxy().await {
                Ok(proxy) => proxy.add_oauth(provider).await.map_err(said),
                Err(why) => Err(why),
            };
            {
                let mut state = pane.state.borrow_mut();
                if let Some(at) = state.waiting.iter().position(|(one, _)| *one == provider) {
                    state.waiting.remove(at);
                }
                if let Err(why) = done {
                    state.locked |= why == LOCKED;
                    state.failed = Some((provider, label, why));
                }
            }
            pane.render();
            pane.refresh();
        });
    }

    fn other_mail(self: &Rc<Self>) {
        let (window, column) = dialog(self.list.root(), "Add a mail account");
        let fields = fields();
        let labels: Vec<&str> = PRESETS.iter().map(|preset| preset.label).collect();
        let provider = gtk::DropDown::from_strings(&labels);
        provider.add_css_class("choice");
        provider.set_widget_name("accounts:provider");
        fields.append(&field("Provider", &provider));
        let email = entry("accounts:email", "ada@example.org");
        fields.append(&field("Email address", &email));
        let password = secret("accounts:password", true);
        fields.append(&field("Password or app password", &password));
        fields.append(&ui::note(
            "iCloud, Fastmail and Yahoo want an app password, made in your account's security settings.",
        ));
        let imap = entry("accounts:imap", "imap.example.org:993");
        fields.append(&field("Incoming mail server (IMAP)", &imap));
        let smtp = entry("accounts:smtp", "smtp.example.org:465");
        fields.append(&field("Outgoing mail server (SMTP)", &smtp));
        provider.connect_selected_notify({
            let (imap, smtp) = (imap.clone(), smtp.clone());
            move |provider| {
                if let Some(preset) = PRESETS.get(provider.selected() as usize) {
                    let (incoming, outgoing) = preset.servers();
                    imap.set_text(&incoming);
                    smtp.set_text(&outgoing);
                }
            }
        });
        let submit = {
            let (provider, email, password) = (provider.clone(), email.clone(), password.clone());
            move || {
                let preset = PRESETS
                    .get(provider.selected() as usize)
                    .unwrap_or(&PRESETS[0]);
                let password = Zeroizing::new(password.text().to_string());
                let new = new_mail(preset, &email.text(), &password, &imap.text(), &smtp.text())?;
                Ok(Adding::Mail { new, password })
            }
        };
        self.finish_form(&window, &column, fields, &[&password], None, submit);
    }

    fn manor(self: &Rc<Self>) {
        let (window, column) = dialog(self.list.root(), "Add a manor");
        let fields = fields();
        let address = entry("accounts:address", "https://wall.example.org");
        fields.append(&field("Address", &address));
        // No peek: a token is never shown.
        let token = secret("accounts:token", false);
        fields.append(&field("Token, if it asks for one", &token));
        // The answer is about what was asked: an edit clears it, and one still on its way is dropped.
        let answer = ui::note("");
        answer.set_widget_name("accounts:answer");
        // No empty line while there is nothing to say.
        answer.set_visible(false);
        answer.connect_label_notify(|answer| answer.set_visible(!answer.label().is_empty()));
        let asked = Rc::new(Cell::new(0u32));
        let edited = {
            let (answer, asked) = (answer.clone(), asked.clone());
            move || {
                asked.set(asked.get() + 1);
                answer.remove_css_class("reachable");
                answer.set_label("");
            }
        };
        address.connect_changed({
            let edited = edited.clone();
            move |_| edited()
        });
        token.connect_changed(move |_| edited());
        let test = ui::button("Test", {
            let (pane, address, token, answer) = (
                Rc::downgrade(self),
                address.clone(),
                token.clone(),
                answer.clone(),
            );
            move |_| {
                let Some(pane) = pane.upgrade() else { return };
                asked.set(asked.get() + 1);
                let token = Zeroizing::new(token.text().to_string());
                let address = match manor_address(&address.text(), &token) {
                    Ok(address) => address,
                    Err(why) => return answer.set_label(&why),
                };
                answer.set_label("Asking the manor…");
                let (answer, asked, mine) = (answer.clone(), asked.clone(), asked.get());
                glib::spawn_future_local(async move {
                    let text = match pane.connection().await {
                        Ok(connection) => test_manor(&connection, &address, token.trim())
                            .await
                            .map_or_else(untested, |word| verdict(&word)),
                        Err(why) => why,
                    };
                    if asked.get() == mine {
                        if text == verdict("reachable") {
                            answer.add_css_class("reachable");
                        }
                        answer.set_label(&text);
                    }
                });
            }
        });
        test.set_widget_name("accounts:test");
        test.set_sensitive(MANOR_CAN_TEST);
        ui::name(&test, "Test the connection to the manor");
        if !MANOR_CAN_TEST {
            fields.append(&ui::note("Testing the connection isn't available yet."));
        }
        fields.append(&answer);
        let submit = {
            let (address, token) = (address.clone(), token.clone());
            move || {
                let token = Zeroizing::new(token.text().to_string());
                let address = manor_address(&address.text(), &token)?;
                Ok(Adding::Manor { address, token })
            }
        };
        self.finish_form(&window, &column, fields, &[&token], Some(&test), submit);
    }

    /// Adds a form's fields, its error line and its buttons. `submit` reads the form; what is wrong with it, or what
    /// the service says, stays in the form. While the service adds, the form takes nothing more and stays open: the
    /// account can't be called back. The secrets are wiped from their entries when the window goes.
    fn finish_form(
        self: &Rc<Self>,
        window: &gtk::Window,
        column: &gtk::Box,
        fields: gtk::Box,
        secrets: &[&gtk::PasswordEntry],
        other: Option<&gtk::Button>,
        submit: impl Fn() -> Result<Adding, String> + 'static,
    ) {
        column.append(&fields);
        let progress = ui::note("");
        progress.set_visible(false);
        column.append(&progress);
        let error = ui::note("");
        error.add_css_class("error");
        error.set_visible(false);
        column.append(&error);
        let add = gtk::Button::with_label("Add account");
        add.add_css_class("small");
        add.add_css_class("suggested-action");
        add.set_widget_name("accounts:confirm");
        let secrets: Vec<gtk::PasswordEntry> = secrets.iter().map(|&entry| entry.clone()).collect();
        // Not the button's sensitivity alone: Enter in a field emits `clicked` on an insensitive button too.
        let busy = Rc::new(Cell::new(false));
        add.connect_clicked({
            let (pane, window, error, progress, busy) = (
                Rc::downgrade(self),
                window.downgrade(),
                error.clone(),
                progress.clone(),
                busy.clone(),
            );
            let secrets = secrets.clone();
            move |button| {
                let Some(pane) = pane.upgrade() else { return };
                if busy.get() {
                    return;
                }
                let adding = match submit() {
                    Ok(adding) => adding,
                    Err(why) => {
                        error.set_label(&why);
                        error.set_visible(true);
                        return;
                    }
                };
                busy.set(true);
                fields.set_sensitive(false);
                button.set_sensitive(false);
                error.set_visible(false);
                progress.set_label("Adding the account…");
                progress.set_visible(true);
                pane.say(None);
                let (window, fields, button) = (window.clone(), fields.clone(), button.clone());
                let (error, progress, busy) = (error.clone(), progress.clone(), busy.clone());
                let secret = secrets.first().cloned();
                glib::spawn_future_local(async move {
                    let done = match pane.proxy().await {
                        Ok(proxy) => adding.add(&proxy).await.map_err(said),
                        Err(why) => Err(why),
                    };
                    busy.set(false);
                    progress.set_visible(false);
                    let open = window.upgrade().filter(|window| window.is_visible());
                    match (done, open) {
                        (Ok(()), Some(window)) => window.close(),
                        (Ok(()), None) => {}
                        (Err(why), Some(_)) => {
                            error.set_label(&why);
                            error.set_visible(true);
                            fields.set_sensitive(true);
                            button.set_sensitive(true);
                            // Going insensitive dropped the focus.
                            if let Some(secret) = secret {
                                secret.grab_focus();
                            }
                        }
                        // The window was taken away with Settings' own.
                        (Err(why), None) => pane.failed("The account wasn't added.", &why),
                    }
                    pane.refresh();
                });
            }
        });
        let buttons = buttons();
        buttons.append(&cancel(window));
        if let Some(other) = other {
            buttons.append(other);
        }
        buttons.append(&add);
        column.append(&buttons);
        for entry in &secrets {
            let add = add.clone();
            entry.connect_activate(move |_| add.emit_clicked());
        }
        window.connect_close_request(move |_| {
            // Cancel, Escape and the close button all come here.
            if busy.get() {
                progress.set_label("Still adding the account. Answer the keyring if it is asking.");
                return glib::Propagation::Stop;
            }
            for entry in &secrets {
                entry.set_text("");
            }
            glib::Propagation::Proceed
        });
        window.present();
    }
}

/// A form that passed, ready for the service.
enum Adding {
    Mail {
        new: NewMail,
        password: Zeroizing<String>,
    },
    Manor {
        address: String,
        token: Zeroizing<String>,
    },
}

impl Adding {
    async fn add(&self, proxy: &AccountsProxy<'_>) -> zbus::Result<()> {
        match self {
            Adding::Mail { new, password } => proxy
                .add_password(new.provider, &new.email, password, &new.extra)
                .await
                .map(drop),
            Adding::Manor { address, token } => {
                proxy.add_manor(address, token.trim()).await.map(drop)
            }
        }
    }
}

/// A choice in the "Other mail" form.
struct Preset {
    label: &'static str,
    /// What autark-accounts calls it.
    provider: &'static str,
}

const PRESETS: &[Preset] = &[
    Preset {
        label: "Other",
        provider: "generic",
    },
    Preset {
        label: "iCloud",
        provider: "icloud",
    },
    Preset {
        label: "Fastmail",
        provider: "fastmail",
    },
    Preset {
        label: "Yahoo",
        provider: "generic",
    },
];

impl Preset {
    /// Its IMAP and SMTP servers, empty for "Other". autark-accounts knows iCloud's and Fastmail's, not Yahoo's.
    fn servers(&self) -> (String, String) {
        if self.label == "Yahoo" {
            return (
                "imap.mail.yahoo.com:993".to_owned(),
                "smtp.mail.yahoo.com:465".to_owned(),
            );
        }
        model::preset(self.provider, "a@example.org")
            .map(|account| (account.imap, account.smtp))
            .unwrap_or_default()
    }
}

/// The arguments of `add_password`, without the password.
#[derive(Debug, PartialEq, Eq)]
struct NewMail {
    provider: &'static str,
    email: String,
    /// The servers as JSON.
    extra: String,
}

/// Checks the "Other mail" form. A server left empty is the preset's.
fn new_mail(
    preset: &Preset,
    email: &str,
    password: &str,
    imap: &str,
    smtp: &str,
) -> Result<NewMail, String> {
    let email = email.trim();
    let whole = email
        .split_once('@')
        .is_some_and(|(name, domain)| !name.is_empty() && !domain.is_empty());
    if !whole || !model::valid_email(email) {
        return Err("Type your email address, like ada@example.org.".to_owned());
    }
    if password.is_empty() {
        return Err("Type the password or app password.".to_owned());
    }
    let (incoming, outgoing) = preset.servers();
    let imap = server(imap, 993)?.unwrap_or(incoming);
    let smtp = server(smtp, 465)?.unwrap_or(outgoing);
    if imap.is_empty() || smtp.is_empty() {
        return Err("Type both mail servers, IMAP and SMTP. Your provider lists them.".to_owned());
    }
    Ok(NewMail {
        provider: preset.provider,
        email: email.to_owned(),
        extra: serde_json::json!({ "imap": imap, "smtp": smtp }).to_string(),
    })
}

/// A server as `host:port`, with `default` for a port left out; none when nothing is typed.
fn server(text: &str, default: u16) -> Result<Option<String>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let wrong =
        || format!("“{text}” isn't a server, like mail.example.org or mail.example.org:{default}.");
    let (host, port) = if text.ends_with(']') {
        (text.to_owned(), default)
    } else {
        model::host_port(text, default).map_err(|_| wrong())?
    };
    let plain = match host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        Some(address) => address.parse::<std::net::Ipv6Addr>().is_ok(),
        None => host
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_')),
    };
    if !plain || port == 0 {
        return Err(wrong());
    }
    Ok(Some(format!("{host}:{port}")))
}

/// Checks the Manor form as autark-accounts will: the address to send.
fn manor_address(address: &str, token: &str) -> Result<String, String> {
    let token = model::manor_token(token).map_err(|why| sentence(&why))?;
    model::manor(address, token.is_some()).map_err(|why| sentence(&why))?;
    Ok(address.trim().to_owned())
}

/// Asks autark-manor whether the wall at `address` takes `token`: `reachable`, `refused` or `offline`.
async fn test_manor(
    connection: &zbus::Connection,
    address: &str,
    token: &str,
) -> zbus::Result<String> {
    let name = "org.autark.Manor1";
    connection
        .call_method(
            Some(name),
            "/org/autark/Manor1",
            Some(name),
            "Test",
            &(address, token),
        )
        .await?
        .body()
        .deserialize()
}

fn verdict(word: &str) -> String {
    match word {
        "reachable" => "Reachable: the manor answers.",
        "refused" => "Refused: the manor didn't take the token.",
        "offline" => "Offline: the manor didn't answer.",
        _ => "The manor test gave an answer that can't be read.",
    }
    .to_owned()
}

/// Whether the keyring's default collection is locked; none when it can't be asked. Asks for no password.
async fn keyring_locked(connection: &zbus::Connection) -> Option<bool> {
    const SECRETS: &str = "org.freedesktop.secrets";
    let collection: zbus::OwnedObjectPath = connection
        .call_method(
            Some(SECRETS),
            "/org/freedesktop/secrets",
            Some("org.freedesktop.Secret.Service"),
            "ReadAlias",
            &("default",),
        )
        .await
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    if collection.as_str() == "/" {
        return None;
    }
    let locked: zbus::OwnedVariant = connection
        .call_method(
            Some(SECRETS),
            collection.as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.Secret.Collection", "Locked"),
        )
        .await
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    bool::try_from(locked).ok()
}

const LOCKED: &str = "The keyring is locked.";

fn waiting_for(label: &str) -> String {
    format!("Waiting for you to sign in to {label} in your browser…")
}

/// The providers whose sign-in is made in the browser.
fn oauth_provider(provider: &str) -> Option<(&'static str, &'static str)> {
    match provider {
        "google" => Some(("google", "Google")),
        "outlook" => Some(("outlook", "Microsoft")),
        _ => None,
    }
}

/// Puts the provider's tile at the start of its row.
fn signed(row: &gtk::Box, provider: &str) {
    const MAIL: &str = "M3 6h18v12H3zM3 7.5l9 6 9-6";
    const HOUSE: &str = "M4 10.5 12 4l8 6.5V20H4zM10 20v-6h4v6";
    let tile = match provider {
        "google" => ui::tile(32, |_| "#FF383C", MAIL),
        "outlook" => ui::tile(32, |_| "#00C0E8", MAIL),
        model::MANOR => ui::tile(32, |_| "#FF8D28", HOUSE),
        _ => ui::tile(32, |_| "#0088FF", MAIL),
    };
    tile.set_valign(gtk::Align::Center);
    row.prepend(&tile);
    row.set_spacing(12);
    row.add_css_class("item");
}

/// A notice about something that failed: its sign and title are red.
fn red(card: gtk::Box) -> gtk::Box {
    card.add_css_class("danger");
    // The kit's sign is the warning's colour.
    if let Some(sign) = card.first_child() {
        card.remove(&sign);
    }
    card.prepend(&picture::alarm());
    card
}

/// Why the manor couldn't be asked, naming the manor's service and not the accounts'.
fn untested(error: zbus::Error) -> String {
    format!(
        "Couldn't test the manor. {}",
        sentence(&bus::message(error, "Manor"))
    )
}

/// A failed call in plain words.
fn said(error: zbus::Error) -> String {
    plain_error(&bus::message(error, "Accounts"))
}

/// What the service said, in plain words.
fn plain_error(why: &str) -> String {
    let no_client = |name: &str, table: &str| {
        format!(
            "{name} sign-in isn't set up: ~/.config/autark/accounts.toml has no {name} client ID \
             (client_id under [{table}])."
        )
    };
    if secrets::is_locked(why) {
        LOCKED.to_owned()
    } else if why.contains("no Google sign-in client") {
        no_client("Google", "google")
    } else if why.contains("no Microsoft sign-in client") {
        no_client("Microsoft", "microsoft")
    } else if why.contains("the keyring was not unlocked") {
        "The keyring wasn't unlocked.".to_owned()
    } else if why.contains("the sign-in was refused") {
        "The sign-in was turned down.".to_owned()
    } else {
        sentence(why)
    }
}

/// The first line of `text`, kept short, with a capital and a full stop.
fn sentence(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let mut short: String = line.chars().take(200).collect();
    if short.len() < line.len() {
        short.push('…');
    } else if !short.is_empty() && !short.ends_with(['.', '!', '?', '…']) {
        short.push('.');
    }
    let mut letters = short.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

fn provider_name(account: &Account) -> &'static str {
    match account.provider.as_str() {
        "google" => "Google",
        "outlook" => "Microsoft",
        "icloud" => "iCloud",
        "fastmail" => "Fastmail",
        model::MANOR => "Manor",
        _ if account.imap.starts_with("imap.mail.yahoo.com") => "Yahoo",
        _ => "Mail account",
    }
}

/// "Google account", or just "mail account" for one with no provider's name.
fn account_noun(account: &Account) -> String {
    match provider_name(account) {
        "Mail account" => "mail account".to_owned(),
        name => format!("{name} account"),
    }
}

fn address(account: &Account) -> &str {
    if account.is_manor() {
        &account.url
    } else {
        &account.email
    }
}

fn used_for(account: &Account) -> &'static str {
    match (
        account.is_manor(),
        account.has_mail(),
        !account.carddav.is_empty(),
    ) {
        (true, ..) => "Manor",
        (_, true, true) => "Mail and contacts",
        (_, true, false) => "Mail",
        (_, false, true) => "Contacts",
        _ => "Not used by any app",
    }
}

/// The question before an account is removed: its title and body.
fn removal(account: &Account) -> (String, String) {
    let lost = if account.is_manor() {
        "The manor widgets stop showing it, and its token is removed from your keyring. Nothing changes on the manor."
    } else {
        "Mail and Contacts stop using it, and its saved sign-in is removed from your keyring. Nothing is deleted on \
         the server."
    };
    (
        format!("Remove this {}?", account_noun(account)),
        format!("{}\n\n{lost}", address(account)),
    )
}

/// A line of words where a row would be.
fn line(text: &str) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 20);
    ui::mark_row(&line);
    line.append(&ui::note(text));
    line
}

/// A small modal window with its heading; Escape closes it.
fn dialog(root: Option<gtk::Root>, title: &str) -> (gtk::Window, gtk::Box) {
    let parent = root.and_downcast::<gtk::Window>();
    let window = gtk::Window::builder()
        .title(title)
        .modal(true)
        .resizable(false)
        .default_width(440)
        .build();
    window.set_transient_for(parent.as_ref());
    window.set_application(parent.and_then(|parent| parent.application()).as_ref());
    window.add_css_class("settings");
    window.add_css_class("dialog");
    window.add_css_class("accounts-dialog");
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.add_css_class("page");
    let heading = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .wrap(true)
        .build();
    heading.add_css_class("title");
    column.append(&heading);
    window.set_child(Some(&column));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed({
        let window = window.downgrade();
        move |_, key, _, _| match (key, window.upgrade()) {
            (gtk::gdk::Key::Escape, Some(window)) => {
                window.close();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    window.add_controller(keys);
    (window, column)
}

fn buttons() -> gtk::Box {
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    buttons
}

fn cancel(window: &gtk::Window) -> gtk::Button {
    let window = window.downgrade();
    let cancel = ui::button("Cancel", move |_| {
        if let Some(window) = window.upgrade() {
            window.close();
        }
    });
    cancel.set_widget_name("accounts:cancel");
    cancel
}

/// The box of a form's fields, which go insensitive together while the form is being sent.
fn fields() -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, 12)
}

/// A form's label over its control, which the label also names.
fn field(label: &str, control: &(impl IsA<gtk::Widget> + IsA<gtk::Accessible>)) -> gtk::Box {
    ui::name(control, label);
    users::beside(label, control)
}

fn entry(name: &str, example: &str) -> gtk::Entry {
    let entry = gtk::Entry::builder().placeholder_text(example).build();
    entry.add_css_class("field");
    entry.set_widget_name(name);
    entry
}

fn secret(name: &str, peek: bool) -> gtk::PasswordEntry {
    let entry = gtk::PasswordEntry::builder().show_peek_icon(peek).build();
    entry.add_css_class("field");
    entry.set_widget_name(name);
    entry
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use zbus::object_server::SignalEmitter;

    use super::*;
    use crate::ui::tests::tree::unnamed;

    fn preset(label: &str) -> &'static Preset {
        PRESETS
            .iter()
            .find(|preset| preset.label == label)
            .expect(label)
    }

    fn servers(new: &NewMail) -> (String, String) {
        let extra: serde_json::Value = serde_json::from_str(&new.extra).expect("JSON");
        let field = |key: &str| extra[key].as_str().expect(key).to_owned();
        (field("imap"), field("smtp"))
    }

    fn pair(imap: &str, smtp: &str) -> (String, String) {
        (imap.to_owned(), smtp.to_owned())
    }

    #[test]
    fn a_preset_fills_the_servers_left_empty() {
        for (label, provider, imap, smtp) in [
            (
                "iCloud",
                "icloud",
                "imap.mail.me.com:993",
                "smtp.mail.me.com:587",
            ),
            (
                "Fastmail",
                "fastmail",
                "imap.fastmail.com:993",
                "smtp.fastmail.com:465",
            ),
            (
                "Yahoo",
                "generic",
                "imap.mail.yahoo.com:993",
                "smtp.mail.yahoo.com:465",
            ),
        ] {
            let new = new_mail(preset(label), " ada@example.org ", "pw", "", " ").expect(label);
            assert_eq!(new.provider, provider);
            assert_eq!(new.email, "ada@example.org");
            assert_eq!(servers(&new), pair(imap, smtp), "{label}");
        }
        // A server typed over a preset's wins.
        let new = new_mail(preset("iCloud"), "ada@example.org", "pw", "mail.x.org", "").unwrap();
        assert_eq!(
            servers(&new),
            pair("mail.x.org:993", "smtp.mail.me.com:587")
        );
    }

    #[test]
    fn other_mail_needs_an_address_a_password_and_both_servers() {
        let other = preset("Other");
        for email in ["", "ada", "@example.org", "ada@", "a da@example.org"] {
            let why = new_mail(other, email, "pw", "i.x.org", "s.x.org").unwrap_err();
            assert!(why.contains("email address"), "{email}: {why}");
        }
        let why = new_mail(other, "ada@x.org", "", "i.x.org", "s.x.org").unwrap_err();
        assert!(why.contains("password"), "{why}");
        for (imap, smtp) in [("", ""), ("i.x.org", ""), ("", "s.x.org")] {
            let why = new_mail(other, "ada@x.org", "pw", imap, smtp).unwrap_err();
            assert!(why.contains("both mail servers"), "{why}");
        }
        let new = new_mail(other, "ada@x.org", "pw", "i.x.org:143", "[::1]").unwrap();
        assert_eq!(new.provider, "generic");
        assert_eq!(servers(&new), pair("i.x.org:143", "[::1]:465"));
        // The password goes by itself, never in the settings.
        let new = new_mail(other, "ada@x.org", "hunter2", "i.x.org", "s.x.org").unwrap();
        assert!(!format!("{new:?}").contains("hunter2"));
        for wrong in [
            "imaps://i.x.org",
            "i.x.org/mail",
            "i x.org",
            "ada@i.x.org",
            "i.x.org:0",
            "i.x.org:99999",
            "i.x.org:",
            "[nope]:993",
        ] {
            let why = new_mail(other, "ada@x.org", "pw", wrong, "s.x.org").unwrap_err();
            assert!(why.contains("isn't a server"), "{wrong}: {why}");
        }
    }

    #[test]
    fn a_manor_is_an_https_address_with_a_plain_token_or_none() {
        assert_eq!(
            manor_address(" https://wall.example.org ", "").unwrap(),
            "https://wall.example.org"
        );
        assert!(manor_address("https://wall.example.org:8443/wall", "abc").is_ok());
        for address in ["", "wall.example.org", "http://wall.example.org"] {
            let why = manor_address(address, "").unwrap_err();
            assert!(why.starts_with("A manor address looks like"), "{why}");
        }
        let why = manor_address("https://wall.example.org", "se cret").unwrap_err();
        assert!(
            why.starts_with("A token") && !why.contains("se cret"),
            "{why}"
        );
    }

    #[test]
    fn errors_are_in_plain_words() {
        assert_eq!(
            plain_error(
                "“a” was not removed: the keyring: the keyring is locked, so the secret was not removed"
            ),
            LOCKED
        );
        for (name, table) in [("Google", "google"), ("Microsoft", "microsoft")] {
            let said = plain_error(&format!(
                "no {name} sign-in client is set in accounts.toml (`[{table}]`)"
            ));
            assert!(
                said.contains(&format!("no {name} client ID"))
                    && said.contains("accounts.toml")
                    && said.contains(&format!("[{table}]")),
                "{said}"
            );
        }
        assert_eq!(
            plain_error("the keyring: the keyring was not unlocked"),
            "The keyring wasn't unlocked."
        );
        assert_eq!(
            plain_error("Accounts isn't running."),
            "Accounts isn't running."
        );
        assert_eq!(
            plain_error("no port to listen on: x\nmore"),
            "No port to listen on: x."
        );
        let long = plain_error(&"a".repeat(500));
        assert_eq!(long.chars().count(), 201);
        assert_eq!(verdict("reachable"), "Reachable: the manor answers.");
        assert!(verdict("refused").starts_with("Refused"));
        assert!(verdict("offline").starts_with("Offline"));
        assert!(verdict("<b>").contains("can't be read"));
    }

    #[test]
    fn a_row_says_what_an_account_is_for() {
        let account = |provider: &str| model::preset(provider, "ada@example.org").unwrap();
        assert_eq!(used_for(&account("google")), "Mail and contacts");
        assert_eq!(used_for(&account("outlook")), "Mail");
        let mut contacts = account("generic");
        contacts.carddav = "https://x.org/".to_owned();
        assert_eq!(used_for(&contacts), "Contacts");
        let manor = model::manor("https://wall.example.org", true).unwrap();
        assert_eq!(
            (provider_name(&manor), address(&manor), used_for(&manor)),
            ("Manor", "https://wall.example.org", "Manor")
        );
        let mut yahoo = account("generic");
        yahoo.imap = preset("Yahoo").servers().0;
        assert_eq!(provider_name(&yahoo), "Yahoo");
    }

    /// What the fake accounts service holds and was asked, and whether the fake keyring is locked.
    #[derive(Clone, Default)]
    struct Fake {
        accounts: Arc<Mutex<Vec<Account>>>,
        calls: Arc<Mutex<Vec<String>>>,
        /// How often the list was read.
        lists: Arc<AtomicUsize>,
        locked: Arc<AtomicBool>,
    }

    impl Fake {
        fn called(&self, what: &str) -> bool {
            self.calls.lock().unwrap().iter().any(|call| call == what)
        }

        fn asked(&self, call: String) {
            self.calls.lock().unwrap().push(call);
        }
    }

    #[zbus::interface(name = "org.autark.Accounts1")]
    impl Fake {
        fn list(&self) -> String {
            self.lists.fetch_add(1, Ordering::SeqCst);
            serde_json::to_string(&*self.accounts.lock().unwrap()).unwrap()
        }

        fn add_oauth(&self, provider: String) -> zbus::fdo::Result<String> {
            self.asked(format!("add_oauth {provider}"));
            Err(zbus::fdo::Error::Failed(
                "no Google sign-in client is set in accounts.toml (`[google]`)".to_owned(),
            ))
        }

        fn add_password(
            &self,
            provider: String,
            email: String,
            password: String,
            extra: String,
        ) -> String {
            self.asked(format!(
                "add_password {provider} {email} {password} {extra}"
            ));
            let mut account = model::preset(&provider, &email).unwrap();
            account.id = "added".to_owned();
            account.imap = "i.x.org:993".to_owned();
            account.smtp = "s.x.org:465".to_owned();
            self.accounts.lock().unwrap().push(account);
            "added".to_owned()
        }

        fn add_manor(&self, address: String, token: String) -> String {
            self.asked(format!("add_manor {address} {token}"));
            "wall".to_owned()
        }

        fn remove(&self, id: String) -> zbus::fdo::Result<()> {
            self.asked(format!("remove {id}"));
            if self.locked.load(Ordering::SeqCst) {
                return Err(zbus::fdo::Error::Failed(format!(
                    "“{id}” was not removed: the keyring: {}, so the secret was not removed",
                    secrets::LOCKED
                )));
            }
            self.accounts
                .lock()
                .unwrap()
                .retain(|account| account.id != id);
            Ok(())
        }

        fn unlock(&self) {
            self.asked("unlock".to_owned());
            self.locked.store(false, Ordering::SeqCst);
        }

        #[zbus(signal)]
        async fn accounts_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    }

    struct FakeManor;

    #[zbus::interface(name = "org.autark.Manor1")]
    impl FakeManor {
        fn test(&self, _address: String, _token: String) -> String {
            "refused".to_owned()
        }
    }

    struct FakeSecrets;

    #[zbus::interface(name = "org.freedesktop.Secret.Service")]
    impl FakeSecrets {
        fn read_alias(&self, _name: String) -> zbus::OwnedObjectPath {
            zbus::OwnedObjectPath::try_from(COLLECTION).unwrap()
        }
    }

    struct FakeCollection(Arc<AtomicBool>);

    #[zbus::interface(name = "org.freedesktop.Secret.Collection")]
    impl FakeCollection {
        #[zbus(property)]
        fn locked(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";

    /// A `dbus-daemon` of the test's own, stopped when this drops, so no real service is ever talked to.
    struct PrivateBus {
        child: std::process::Child,
        address: String,
    }

    impl PrivateBus {
        fn start() -> PrivateBus {
            use std::io::BufRead;
            let mut child = std::process::Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("dbus-daemon");
            let mut address = String::new();
            std::io::BufReader::new(child.stdout.take().expect("its output"))
                .read_line(&mut address)
                .expect("its address");
            PrivateBus {
                child,
                address: address.trim().to_owned(),
            }
        }

        fn connect(&self) -> zbus::connection::Builder<'_> {
            zbus::connection::Builder::address(self.address.as_str())
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Runs the main loop until `done` holds, five seconds at most.
    #[track_caller]
    fn until(what: &str, done: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn spin() {
        let end = Instant::now() + Duration::from_millis(200);
        until("a moment", || Instant::now() > end);
    }

    fn all_under(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![root.clone()];
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(all_under(&widget));
            child = widget.next_sibling();
        }
        found
    }

    #[track_caller]
    fn named<W: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>, name: &str) -> W {
        all_under(root.upcast_ref())
            .into_iter()
            .find(|widget| widget.widget_name() == name)
            .unwrap_or_else(|| panic!("no {name}"))
            .downcast()
            .unwrap_or_else(|_| panic!("{name} is another kind of widget"))
    }

    fn click(root: &impl IsA<gtk::Widget>, name: &str) {
        named::<gtk::Button>(root, name).emit_clicked();
    }

    /// The words on screen under `root`.
    fn words(root: &impl IsA<gtk::Widget>) -> String {
        all_under(root.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .filter(|label| label.is_mapped())
            .map(|label| label.text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn dialogs(holder: &gtk::Window) -> Vec<gtk::Window> {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|top| top.downcast::<gtk::Window>().ok())
            .filter(|top| top.is_visible() && top != holder)
            .collect()
    }

    /// Opens "Add account…" and then the kind asked for.
    fn open(holder: &gtk::Window, kind: &str) -> gtk::Window {
        click(holder, "accounts:add");
        until("the chooser", || dialogs(holder).len() == 1);
        let chooser = dialogs(holder).remove(0);
        assert_eq!(unnamed(chooser.upcast_ref()), Vec::<String>::new());
        fits(&chooser, 960);
        click(&chooser, &format!("add:{kind}"));
        spin();
        dialogs(holder).pop().unwrap_or_else(|| holder.clone())
    }

    /// At text 1.0 and 1.3, what `window` holds asks for no more than `budget` px.
    #[track_caller]
    fn fits(window: &gtk::Window, budget: i32) {
        let settings = gtk::Settings::default().expect("settings");
        for scale in [1.3, 1.0] {
            settings.set_gtk_xft_dpi((96.0 * scale * 1024.0) as i32);
            spin();
            // Under a pane's scrolled window, what its content asks for.
            let child = window.child().expect("a child");
            let content = child
                .downcast_ref::<gtk::ScrolledWindow>()
                .and_then(|scrolled| scrolled.child())
                .unwrap_or_else(|| child.clone());
            let width = content.measure(gtk::Orientation::Horizontal, -1).0;
            assert!(width <= budget, "{width} px at {scale}, over {budget}");
        }
    }

    /// These tests open windows: only on a private Broadway display (`gtk4-broadwayd :7 &`, then `HOME=$(mktemp -d)
    /// XDG_CONFIG_HOME=$HOME/.config GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 dbus-run-session -- cargo test -p
    /// autark-settings <name> -- --ignored`) or in the look harness's headless session (`tests/look/session.sh`),
    /// only in a throwaway HOME, and one test at a time: GTK starts once in a process.
    fn private_display() {
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        assert!(
            var("GDK_BACKEND") == "broadway" || var("XDG_RUNTIME_DIR").starts_with("/tmp/lk."),
            "this test opens windows: run it on a private display (see private_display)"
        );
        let home = var("HOME");
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {home}"
        );
    }

    /// An account added by another program shows without the pane being opened again.
    #[test]
    #[ignore = "needs a private display"]
    fn the_accounts_pane_reads_again_when_the_accounts_change() {
        private_display();
        let bus = PrivateBus::start();
        let fake = Fake::default();
        let account = |id: &str, email: &str| {
            let mut account = model::preset("google", email).unwrap();
            account.id = id.to_owned();
            account
        };
        *fake.accounts.lock().unwrap() = vec![account("one", "ada@gmail.com")];
        let (server, client) = glib::MainContext::default().block_on(async {
            let server = bus
                .connect()
                .name("org.autark.Accounts1")
                .serve_at("/org/autark/Accounts1", fake.clone())
                .build()
                .await
                .expect("the fake service");
            let client = bus.connect().build().await.expect("the client");
            (server, client)
        });

        gtk::init().expect("a private display");
        let pane = build_on(Some(client));
        // It reads once it listens, so nothing changed between the two is missed.
        until("the first read", || fake.lists.load(Ordering::SeqCst) == 1);
        let holder = gtk::Window::new();
        holder.set_child(Some(&pane));
        holder.present();
        let listed = |text: &str| words(&holder).contains(text);
        until("the list", || listed("ada@gmail.com"));
        spin();

        fake.accounts
            .lock()
            .unwrap()
            .push(account("two", "grace@gmail.com"));
        assert!(!listed("grace@gmail.com"));
        glib::MainContext::default().block_on(async {
            let served = server
                .object_server()
                .interface::<_, Fake>("/org/autark/Accounts1")
                .await
                .expect("the fake");
            Fake::accounts_changed(served.signal_emitter())
                .await
                .expect("the signal");
        });
        until("the new account", || listed("grace@gmail.com"));
        holder.close();
    }

    /// The pane against a fake accounts service and keyring on a bus of its own: it lists, adds, and asks before it
    /// removes.
    #[test]
    #[ignore = "needs a private display"]
    fn the_accounts_pane_lists_adds_and_asks_before_removing() {
        private_display();
        let bus = PrivateBus::start();
        let fake = Fake::default();
        let long =
            "a.very.long.name.that.goes.on.and.on.for.a.while@a-long-domain-name.example.org";
        let mut google = model::preset("google", "ada@gmail.com").unwrap();
        google.id = "google".to_owned();
        let mut other = model::preset("generic", long).unwrap();
        other.id = "other".to_owned();
        other.imap = "i.x.org:993".to_owned();
        other.smtp = "s.x.org:465".to_owned();
        let mut manor = model::manor(
            "https://wall.example.org/a/rather/long/path/that/does/not/stop/anywhere/soon/at/all",
            true,
        )
        .unwrap();
        manor.id = "manor".to_owned();
        *fake.accounts.lock().unwrap() = vec![google, other, manor];
        let (server, client) = glib::MainContext::default().block_on(async {
            let server = bus
                .connect()
                .name("org.autark.Accounts1")
                .name("org.freedesktop.secrets")
                .serve_at("/org/autark/Accounts1", fake.clone())
                .serve_at("/org/freedesktop/secrets", FakeSecrets)
                .serve_at(COLLECTION, FakeCollection(fake.locked.clone()))
                .build()
                .await
                .expect("the fake services");
            let client = bus.connect().build().await.expect("the client");
            (server, client)
        });

        gtk::init().expect("a private display");
        crate::load_css();
        let pane = build_on(Some(client));
        let holder = gtk::Window::new();
        holder.add_css_class("settings");
        // The window is 960 and the sidebar 252 of it.
        holder.set_default_size(960 - 252, 640);
        holder.set_child(Some(&pane));
        holder.present();

        // The list.
        let listed = |text: &str| words(&holder).contains(text);
        until("the list", || listed("ada@gmail.com · Mail and contacts"));
        assert!(listed("Google") && listed(&format!("{long} · Mail")));
        assert!(listed("· Manor"), "{}", words(&holder));
        assert!(!listed("The keyring is locked"));
        assert_eq!(unnamed(holder.upcast_ref()), Vec::<String>::new());
        fits(&holder, 960 - 252);

        // Add other mail: what is wrong is said in the form, and nothing is sent until it is right.
        let form = open(&holder, "other");
        assert_eq!(unnamed(form.upcast_ref()), Vec::<String>::new());
        fits(&form, 960);
        click(&form, "accounts:confirm");
        spin();
        assert!(words(&form).contains("Type your email address"));
        assert!(fake.calls.lock().unwrap().is_empty());
        named::<gtk::Entry>(&form, "accounts:email").set_text("new@x.org");
        let password: gtk::PasswordEntry = named(&form, "accounts:password");
        password.set_text("hunter2");
        named::<gtk::Entry>(&form, "accounts:imap").set_text("i.x.org");
        named::<gtk::Entry>(&form, "accounts:smtp").set_text("s.x.org");
        // Enter twice, the second before the first is answered: one account.
        password.emit_by_name::<()>("activate", &[]);
        assert!(!password.is_sensitive(), "the fields are off while adding");
        password.emit_by_name::<()>("activate", &[]);
        // Cancel and closing the window wait for the answer: the account can't be called back.
        click(&form, "accounts:cancel");
        form.close();
        assert!(form.is_visible());
        assert!(words(&form).contains("Still adding the account"));
        assert_eq!(password.text(), "hunter2");
        until("the new account", || listed("new@x.org · Mail"));
        spin();
        let adds = fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.starts_with("add_password"))
            .count();
        assert_eq!(adds, 1, "Enter twice adds once");
        assert!(fake.called(
            r#"add_password generic new@x.org hunter2 {"imap":"i.x.org:993","smtp":"s.x.org:465"}"#
        ));
        until("the form to close", || dialogs(&holder).is_empty());
        assert_eq!(password.text(), "", "the password is wiped");
        assert!(!listed("hunter2"));

        // Remove asks first, and Cancel removes nothing.
        click(&holder, "remove:added");
        let (title, _, cancel) = privileged::take_question().expect("a question");
        assert_eq!(title, "Remove this mail account?");
        cancel.emit_clicked();
        spin();
        assert!(!fake.called("remove added"));
        click(&holder, "remove:added");
        let (_, ok, _) = privileged::take_question().expect("a question");
        spin();
        assert!(!fake.called("remove added"), "asking is not removing");
        ok.emit_clicked();
        until("the account to go", || !listed("new@x.org"));
        assert!(fake.called("remove added"));

        // A missing Google client is said plainly.
        open(&holder, "google");
        until("why Google wasn't added", || listed("no Google client ID"));
        assert!(fake.called("add_oauth google"));
        assert!(!listed("Waiting for you"));

        // A locked keyring: Unlock shows, a removal says why it failed, and Unlock opens it.
        fake.locked.store(true, Ordering::SeqCst);
        pane.set_visible(false);
        spin();
        pane.set_visible(true);
        until("Unlock", || listed("The keyring is locked"));
        click(&holder, "remove:google");
        let (_, ok, _) = privileged::take_question().expect("a question");
        ok.emit_clicked();
        until("why not", || {
            listed("ada@gmail.com wasn't removed. The keyring is locked.")
        });
        click(&holder, "accounts:unlock");
        until("unlocked", || !listed("The keyring is locked"));
        assert!(fake.called("unlock"));

        // A manor: Test asks autark-manor, and the token is sent once and not shown.
        let form = open(&holder, "manor");
        assert_eq!(unnamed(form.upcast_ref()), Vec::<String>::new());
        fits(&form, 960);
        let test: gtk::Button = named(&form, "accounts:test");
        assert!(test.is_sensitive() && !words(&form).contains("isn't available yet"));
        let address: gtk::Entry = named(&form, "accounts:address");
        address.set_text("https://wall.example.org");
        let token: gtk::PasswordEntry = named(&form, "accounts:token");
        assert!(!token.shows_peek_icon());
        token.set_text("s3cret");

        // With no manor service, and then with one that refuses the token.
        let answer: gtk::Label = named(&form, "accounts:answer");
        test.emit_clicked();
        until("no manor service", || {
            answer.text() == "Couldn't test the manor. Manor isn't running."
        });
        glib::MainContext::default().block_on(async {
            server
                .object_server()
                .at("/org/autark/Manor1", FakeManor)
                .await
                .expect("the fake manor");
            server
                .request_name("org.autark.Manor1")
                .await
                .expect("its name");
        });
        test.emit_clicked();
        until("the verdict", || answer.text().starts_with("Refused"));
        address.set_text("https://other.example.org");
        assert_eq!(answer.text(), "", "an edit clears the verdict");
        test.emit_clicked();
        token.set_text("s3cret2");
        spin();
        assert_eq!(
            answer.text(),
            "",
            "a late answer about old words is dropped"
        );
        address.set_text("https://wall.example.org");
        token.set_text("s3cret");
        click(&form, "accounts:confirm");
        until("the manor", || {
            fake.called("add_manor https://wall.example.org s3cret")
        });
        until("the form to close", || dialogs(&holder).is_empty());
        assert_eq!(token.text(), "");
        assert!(!listed("s3cret"));
        holder.close();
    }

    /// A shown pane against a fake service holding `accounts`, on a bus of its own.
    fn shown_with(accounts: Vec<Account>) -> (PrivateBus, Fake, zbus::Connection, gtk::Window) {
        private_display();
        let bus = PrivateBus::start();
        let fake = Fake::default();
        *fake.accounts.lock().unwrap() = accounts;
        let (server, client) = glib::MainContext::default().block_on(async {
            let server = bus
                .connect()
                .name("org.autark.Accounts1")
                .serve_at("/org/autark/Accounts1", fake.clone())
                .build()
                .await
                .expect("the fake service");
            let client = bus.connect().build().await.expect("the client");
            (server, client)
        });
        gtk::init().expect("a private display");
        crate::load_css();
        let holder = gtk::Window::new();
        holder.add_css_class("settings");
        holder.set_default_size(960 - 252, 640);
        holder.set_child(Some(&build_on(Some(client))));
        holder.present();
        until("the list", || fake.lists.load(Ordering::SeqCst) > 0);
        spin();
        (bus, fake, server, holder)
    }

    #[test]
    #[ignore = "needs a private display"]
    fn a_sign_in_that_ran_out_is_asked_for_again() {
        let mut google = model::preset("google", "ada@gmail.com").unwrap();
        google.id = "google".to_owned();
        google.sign_in_expired = true;
        let (_bus, fake, _server, holder) = shown_with(vec![google]);
        until("the warning", || {
            words(&holder).contains("Google needs you to sign in again")
        });
        assert!(words(&holder).contains("Mail and Contacts get nothing new from it until you do."));
        click(&holder, "accounts:again:google");
        // Said at once, before the service has answered.
        assert!(
            words(&holder).contains("Waiting for you to sign in to Google in your browser…"),
            "{}",
            words(&holder)
        );
        assert!(!words(&holder).contains("needs you to sign in again"));
        until("the browser sign-in", || fake.called("add_oauth google"));
        holder.close();
    }

    #[test]
    #[ignore = "needs a private display"]
    fn with_no_accounts_the_pane_offers_to_add_the_first() {
        let (_bus, _fake, _server, holder) = shown_with(Vec::new());
        until("the empty card", || {
            words(&holder).contains("No accounts yet.")
        });
        let add: Vec<gtk::Button> = all_under(holder.upcast_ref())
            .into_iter()
            .filter(|widget| widget.widget_name() == "accounts:add" && widget.is_mapped())
            .filter_map(|widget| widget.downcast().ok())
            .collect();
        assert_eq!(add.len(), 1, "one way to add");
        assert!(add[0].has_css_class("suggested"));
        holder.close();
    }

    /// The people are on Accounts, and a new one is made with the words the helper has always had.
    #[test]
    #[ignore = "needs a private display"]
    fn a_person_is_added_from_accounts_with_the_helper_s_words() {
        let (_bus, _fake, _server, holder) = shown_with(Vec::new());
        assert!(words(&holder).contains("People on this laptop"));
        assert!(words(&holder).contains("You · "), "{}", words(&holder));
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        privileged::fake_helper({
            let calls = calls.clone();
            move |args, _| {
                calls.borrow_mut().push(args.to_vec());
                Ok(String::new())
            }
        });
        click(&holder, "people:add");
        until("the form", || dialogs(&holder).len() == 1);
        let form = dialogs(&holder).remove(0);
        assert_eq!(unnamed(form.upcast_ref()), Vec::<String>::new());
        named::<gtk::Entry>(&form, "person:login").set_text("kim");
        named::<gtk::Entry>(&form, "person:full").set_text("Kim Reyes");
        named::<gtk::PasswordEntry>(&form, "person:password").set_text("made-up");
        named::<gtk::PasswordEntry>(&form, "person:again").set_text("made-up");
        click(&form, "person:confirm");
        spin();
        privileged::answer_prompt(Some("pw"));
        until("the name", || calls.borrow().len() == 2);
        assert_eq!(
            *calls.borrow(),
            [
                vec!["user-add", "kim", "no"],
                vec!["user-fullname", "kim", "Kim Reyes"]
            ]
        );
        holder.close();
    }
}
