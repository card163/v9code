//! The V9 platform account: signing in with GitHub or Google through the browser, the saved sign-in,
//! and the avatar. (Email and phone codes come later.)
//!
//! No window code. The interface calls [`Account::poll`] every frame and reads the state; the
//! network work runs on short-lived threads that wake the window when they have news. The sign-in
//! is saved in `account.json` beside the state file (owner-only on Unix), apart from `state.json`
//! so a state backup does not carry the token.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::i18n::{tr, trf};
use crate::remote::secure::Identity;

mod admin;
mod link;

pub use admin::Preset;
pub use link::{Device, Incoming};
pub(crate) use link::DirectEvent;

pub const DEFAULT_PLATFORM: &str = "https://v9code.v8.hk";
/// Overrides the platform address (development, a self-hosted platform).
pub const PLATFORM_ENV: &str = "V9_PLATFORM_URL";

const CALL_TIMEOUT: Duration = Duration::from_secs(20);
/// How often the browser sign-in is asked whether the user is done.
const POLL_EVERY: Duration = Duration::from_millis(1500);
/// The browser sign-in is given up after this long (the platform forgets it after 10 minutes).
const BROWSER_WAIT: Duration = Duration::from_secs(600);
/// Consecutive failed polls (network down) before the browser sign-in is given up.
const POLL_FAILURES: u32 = 8;
/// The avatar is kept as a square of this many pixels.
const AVATAR_PX: u32 = 96;
const AVATAR_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// The picture sent to the platform is at most this many bytes (the platform refuses more).
const AVATAR_UPLOAD_MAX: usize = 100 * 1024;
/// The longest account name, in characters.
pub const USER_NAME_MAX: usize = 15;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub id: u64,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    /// The picture the account came with can be put back.
    #[serde(default)]
    pub avatar_resettable: bool,
    /// Third-party sign-ins linked to the account (`github`, `google`).
    #[serde(default)]
    pub providers: Vec<String>,
    /// The phone number the account signs in with, masked by the platform (`138****8000`).
    #[serde(default)]
    pub phone: Option<String>,
    /// `user` or `admin`.
    #[serde(default = "default_role")]
    pub role: String,
    /// The reasoning efforts an administrator lets this user pick (values or names as the agent lists them).
    /// Empty: any. Models are not limited.
    #[serde(default)]
    pub allowed_efforts: Vec<String>,
}

fn default_role() -> String {
    "user".into()
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    /// Made once per installation: the same account and key is the same device on the platform.
    client_key: String,
    /// Set when the key just changed to the hardware fingerprint; sent with every sign-in until the platform has moved the record.
    #[serde(default)]
    previous_client_key: String,
    token: String,
    device_id: String,
    user: Option<User>,
    /// The avatar address whose picture is in the cache file.
    avatar_cached_for: String,
    /// This device's long-term encryption key. Made once; the private half never leaves this file.
    #[serde(default)]
    identity: Option<Identity>,
    /// The devices whose keys were compared with the safety code and are pinned, by device id.
    #[serde(default)]
    peers: std::collections::BTreeMap<String, Peer>,
    /// The name the user gave this computer; empty: the machine's own name.
    #[serde(default)]
    device_name: String,
    #[serde(default)]
    device_icon: String,
}

/// What it takes to open a tunnel as this device.
#[derive(Clone)]
pub struct Session {
    pub base: String,
    pub token: String,
    pub device: String,
    pub repaint: Arc<dyn Fn() + Send + Sync>,
}

/// A device of the user's that was checked once: its key is pinned.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Peer {
    pub name: String,
    /// Base64url, as the platform lists it.
    pub public_key: String,
    /// Controlling requests from this device are accepted without asking.
    #[serde(default)]
    pub always_allow: bool,
}

/// What is known of a device's key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    /// Never compared: the safety code has to be checked first.
    Unknown,
    Pinned { always_allow: bool },
    /// The platform lists another key than the one that was checked. Not to be trusted until compared again.
    Changed,
}

/// The avatar, decoded and cut to a square: what the window turns into a texture.
pub struct Avatar {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    GitHub,
    Google,
}

impl Provider {
    /// `github`, `google`: as the platform names them.
    pub fn id(self) -> &'static str {
        match self {
            Provider::GitHub => "github",
            Provider::Google => "google",
        }
    }
}

/// What the account is waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    Idle,
    /// The browser is open on the provider's page.
    Browser(Provider),
    /// The phone number and the code were sent.
    Phone,
    /// The browser is open on the provider's page, to add it to the signed-in account.
    Bind(Provider),
}

/// What the settings button shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    /// The user's picture.
    Avatar,
    /// The usual gear: signed in without a picture (or it has not arrived).
    Default,
    /// Not signed in: the gear, with a prompt to sign in.
    SignIn,
}

struct Signed {
    token: String,
    user: User,
    device_id: String,
}

enum Msg {
    /// The browser should be opened on this page.
    Url { attempt: u64, url: String },
    Signed { attempt: u64, signed: Signed },
    Failed { attempt: u64, message: String },
    /// `/api/me` answered for this token.
    Me { token: String, user: User },
    /// The platform no longer knows this token.
    Expired { token: String },
    Avatar { url: String, avatar: Avatar },
    /// The avatar at this address is stored in the cache file.
    AvatarCached { url: String },
    /// The platform answered a request for a code: how long until another can be asked for, or why not.
    Code { phone: String, result: Result<u64, String> },
    /// The profile after a phone number was bound or removed (for this token), or why not.
    Profile { token: String, result: Result<User, String> },
    /// The end of a provider being added to the account (`Bind`).
    Bound { attempt: u64, result: Result<User, String> },
    /// News from the connection that keeps this computer online (`link`), for this token.
    Link { token: String, event: link::Event },
    /// The connections the platform provides.
    Presets { token: String, list: Vec<Preset> },
}

/// What threads need to report back.
#[derive(Clone)]
struct Net {
    base: String,
    tx: mpsc::Sender<Msg>,
    repaint: Arc<dyn Fn() + Send + Sync>,
}

impl Net {
    fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
        (self.repaint)();
    }
}

pub struct Account {
    path: PathBuf,
    net: Net,
    rx: mpsc::Receiver<Msg>,
    saved: Saved,
    busy: Busy,
    error: Option<String>,
    avatar: Option<Arc<Avatar>>,
    /// Changes whenever the avatar does, so the window knows when to upload a new texture.
    avatar_gen: u64,
    open_url: Option<String>,
    /// The number of the running sign-in; starting another or cancelling bumps it, and what an
    /// older one reports is dropped.
    attempt: Arc<AtomicU64>,
    /// Stops the connection to the platform; there is one while signed in.
    link_stop: Option<Arc<tokio::sync::Notify>>,
    link_online: bool,
    team_events: Vec<String>,
    direct_events: Vec<DirectEvent>,
    devices: Vec<Device>,
    /// Requests to control this computer that nobody has answered yet.
    incoming: Vec<Incoming>,
    /// A code was asked for (the number, and the moment another may be asked for), or is being asked for.
    code: Option<(String, Instant)>,
    code_sending: bool,
    /// A phone number is being bound or removed.
    phone_busy: bool,
    presets: Vec<Preset>,
    presets_gen: u64,
    presets_known: bool,
}

/// Where the account is kept for a state file: `account.json` beside `state.json`; for any other
/// name (tests use one per run) `<name>.account.json`, so runs never share a file.
pub fn path_for(state_path: &Path) -> PathBuf {
    if state_path.file_name().is_some_and(|n| n == "state.json") {
        state_path.with_file_name("account.json")
    } else {
        let stem = state_path.file_stem().and_then(|s| s.to_str()).unwrap_or("v9");
        state_path.with_file_name(format!("{stem}.account.json"))
    }
}

fn platform_url() -> String {
    std::env::var(PLATFORM_ENV).ok().map(|v| v.trim().trim_end_matches('/').to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| DEFAULT_PLATFORM.to_string())
}

impl Account {
    /// Reads the saved sign-in and, when there is one, checks it with the platform and loads the picture.
    pub fn load(path: PathBuf, repaint: Arc<dyn Fn() + Send + Sync>) -> Account {
        Self::load_from(path, platform_url(), repaint)
    }

    pub fn load_from(path: PathBuf, base: String, repaint: Arc<dyn Fn() + Send + Sync>) -> Account {
        let mut saved: Saved = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let mut fresh = false;
        if saved.client_key.is_empty() {
            saved.client_key = format!("v9-{}", uuid::Uuid::new_v4().simple());
        }
        // The platform knows this computer by a fingerprint of its hardware, so deleting the app's data or
        // reinstalling does not make it a new device. The old random key is sent once, to move its record.
        if let Some(fingerprint) = crate::fingerprint::of_this_computer() {
            if saved.client_key != fingerprint {
                saved.previous_client_key = std::mem::replace(&mut saved.client_key, fingerprint);
            }
        }
        if !saved.identity.as_ref().is_some_and(Identity::is_valid) {
            saved.identity = Some(Identity::generate());
            fresh = true;
        }
        let (tx, rx) = mpsc::channel();
        let mut acc = Account {
            path,
            net: Net { base, tx, repaint },
            rx,
            saved,
            busy: Busy::Idle,
            error: None,
            avatar: None,
            avatar_gen: 0,
            open_url: None,
            attempt: Arc::new(AtomicU64::new(0)),
            link_stop: None,
            link_online: false,
            team_events: Vec::new(),
            direct_events: Vec::new(),
            devices: Vec::new(),
            incoming: Vec::new(),
            code: None,
            code_sending: false,
            phone_busy: false,
            presets: Vec::new(),
            presets_gen: 0,
            presets_known: false,
        };
        std::thread::spawn(|| {
            machine_name();
        });
        if fresh {
            acc.save();
        }
        if acc.is_signed_in() {
            acc.check_token();
            acc.load_avatar();
            acc.start_link();
        }
        acc
    }

    pub fn is_signed_in(&self) -> bool {
        !self.saved.token.is_empty()
    }

    pub fn user(&self) -> Option<&User> {
        self.saved.user.as_ref().filter(|_| self.is_signed_in())
    }

    pub fn busy(&self) -> Busy {
        self.busy
    }

    /// The reason the last attempt failed, until the next one starts.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn clear_sign_in_error(&mut self) {
        self.error = None;
    }

    /// Whether this computer is connected to the platform (shown as online on the user's other devices).
    pub fn is_online(&self) -> bool {
        self.link_online
    }

    /// The user's devices and which are online; empty until the platform has said.
    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    /// Requests from other devices to control this computer, once.
    pub fn take_incoming(&mut self) -> Vec<Incoming> {
        std::mem::take(&mut self.incoming)
    }

    /// What a tunnel needs: the platform's address, this device's token and id, and a way to wake the window.
    pub fn session(&self) -> Option<Session> {
        self.is_signed_in().then(|| Session { base: self.net.base.clone(), token: self.saved.token.clone(), device: self.saved.device_id.clone(), repaint: self.net.repaint.clone() })
    }

    /// This device's encryption key pair.
    pub fn identity(&self) -> &Identity {
        // made in `load_from` when missing, and replaced when damaged
        self.saved.identity.as_ref().expect("the identity is made at load")
    }

    /// What is known of `device`'s key (`key`: base64url, as the platform lists it).
    pub fn trust(&self, device: &str, key: &str) -> Trust {
        match self.saved.peers.get(device) {
            None => Trust::Unknown,
            Some(peer) if peer.public_key == key => Trust::Pinned { always_allow: peer.always_allow },
            Some(_) => Trust::Changed,
        }
    }

    /// Remembers that `device`'s key was compared; replaces an older key of the device.
    pub fn pin(&mut self, device: &str, name: &str, key: &str) {
        let always_allow = self.saved.peers.get(device).is_some_and(|p| p.always_allow && p.public_key == key);
        self.saved.peers.insert(device.to_string(), Peer { name: name.to_string(), public_key: key.to_string(), always_allow });
        self.save();
    }

    /// Whether requests from this pinned device are accepted without asking.
    pub fn set_always_allow(&mut self, device: &str, on: bool) {
        if let Some(peer) = self.saved.peers.get_mut(device) {
            peer.always_allow = on;
            self.save();
        }
    }

    pub fn forget_peer(&mut self, device: &str) {
        if self.saved.peers.remove(device).is_some() {
            self.save();
        }
    }

    pub fn peers(&self) -> &std::collections::BTreeMap<String, Peer> {
        &self.saved.peers
    }

    /// This computer's id on the platform.
    pub fn device_id(&self) -> &str {
        &self.saved.device_id
    }

    pub fn platform(&self) -> &str {
        &self.net.base
    }

    /// The picture and a number that changes with it.
    pub fn avatar(&self) -> Option<(u64, Arc<Avatar>)> {
        self.avatar.clone().filter(|_| self.is_signed_in()).map(|a| (self.avatar_gen, a))
    }

    pub fn face(&self) -> Face {
        if !self.is_signed_in() {
            Face::SignIn
        } else if self.avatar.is_some() {
            Face::Avatar
        } else {
            Face::Default
        }
    }

    /// The name of this computer on the platform.
    pub fn device_name(&self) -> &str {
        if self.saved.device_name.is_empty() { machine_name() } else { &self.saved.device_name }
    }

    /// Gives this computer another name (at most `DEVICE_NAME_MAX` characters; empty: back to the machine's own
    /// name) and tells the platform.
    pub fn set_device_name(&mut self, name: &str) {
        let name: String = name.trim().chars().take(DEVICE_NAME_MAX).collect();
        // untouched (the box shows the name cut to the limit when the machine's own is longer)
        if name == self.device_name().chars().take(DEVICE_NAME_MAX).collect::<String>() {
            return;
        }
        self.saved.device_name = name;
        self.save();
        let shown = self.device_name().to_string();
        let device = self.saved.device_id.clone();
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device) {
            d.name = shown.clone();
        }
        self.patch_device(json!({ "name": shown }));
    }

    pub fn device_icon(&self) -> &str {
        &self.saved.device_icon
    }

    pub fn set_device_icon(&mut self, icon: &str) {
        if self.device_icon() == icon { return; }
        self.saved.device_icon = icon.into();
        self.save();
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == self.saved.device_id) {
            d.device_icon = icon.into();
        }
        self.patch_device(json!({ "device_icon": icon }));
    }

    fn patch_device(&self, patch: Value) {
        let device = self.saved.device_id.clone();
        if device.is_empty() || !self.is_signed_in() {
            return;
        }
        let (net, token) = (self.net.clone(), self.saved.token.clone());
        std::thread::spawn(move || {
            let _ = request(&net.base, "PATCH", &format!("/api/devices/{device}"), Some(&token), Some(&patch));
            // read the list again once the platform has the new name, so an older answer still on its way cannot bring the old one back
            if let Ok(r) = request(&net.base, "GET", "/api/devices", Some(&token), None) {
                if let Ok(devices) = serde_json::from_value::<Vec<Device>>(r.body["devices"].clone()) {
                    net.send(Msg::Link { token, event: link::Event::Devices(devices) });
                }
            }
        });
    }

    /// A page for the window to open in the browser, once.
    pub fn take_open_url(&mut self) -> Option<String> {
        self.open_url.take()
    }

    // ---------------------------------------------------------------- sign in

    /// Asks the platform to send a code to `phone` by SMS.
    pub fn send_phone_code(&mut self, phone: &str) {
        if self.code_sending {
            return;
        }
        self.error = None;
        self.code_sending = true;
        let (net, phone) = (self.net.clone(), phone.trim().to_string());
        // signed in, the code is for binding the number to the account; signed out, for signing in
        let (path, token) = if self.is_signed_in() { ("/api/me/phone/send", Some(self.saved.token.clone())) } else { ("/api/auth/phone/send", None) };
        std::thread::spawn(move || {
            let result = match request(&net.base, "POST", path, token.as_deref(), Some(&json!({ "phone": phone }))) {
                Ok(r) if r.status == 200 => Ok(r.body["cooldown"].as_u64().unwrap_or(60)),
                Ok(r) => Err(api_error(&r)),
                Err(message) => Err(message),
            };
            net.send(Msg::Code { phone, result });
        });
    }

    /// Signs in with the code that was sent to `phone`; the first time makes the account.
    pub fn sign_in_phone(&mut self, phone: &str, code: &str) {
        let attempt = self.begin(Busy::Phone);
        let body = json!({ "phone": phone.trim(), "code": code.trim(), "device": device_info(&self.saved.client_key, &self.saved.previous_client_key, &self.identity().public, self.device_name()) });
        let net = self.net.clone();
        std::thread::spawn(move || match request(&net.base, "POST", "/api/auth/phone/verify", None, Some(&body)) {
            Ok(r) if r.status == 200 => match parse_signed(&r.body) {
                Some(signed) => net.send(Msg::Signed { attempt, signed }),
                None => net.send(Msg::Failed { attempt, message: tr("The platform sent an answer this version does not understand").to_string() }),
            },
            Ok(r) => net.send(Msg::Failed { attempt, message: api_error(&r) }),
            Err(message) => net.send(Msg::Failed { attempt, message }),
        });
    }

    /// Binds `phone` to the signed-in account (or changes the account's number to it) with the code sent to it.
    pub fn bind_phone(&mut self, phone: &str, code: &str) {
        self.update_phone("POST", "/api/me/phone/verify".into(), Some(json!({ "phone": phone.trim(), "code": code.trim() })));
    }

    /// Takes the phone number off the account.
    pub fn remove_phone(&mut self) {
        self.update_phone("DELETE", "/api/me/phone".into(), None);
    }

    fn update_phone(&mut self, method: &'static str, path: String, body: Option<Value>) {
        if self.phone_busy || !self.is_signed_in() {
            return;
        }
        self.error = None;
        self.phone_busy = true;
        let (net, token) = (self.net.clone(), self.saved.token.clone());
        std::thread::spawn(move || {
            let result = match request(&net.base, method, &path, Some(&token), body.as_ref()) {
                Ok(r) if r.status == 200 => serde_json::from_value::<User>(r.body["user"].clone()).map_err(|_| tr("The platform sent an answer this version does not understand").to_string()),
                Ok(r) => Err(api_error(&r)),
                Err(message) => Err(message),
            };
            net.send(Msg::Profile { token, result });
        });
    }

    /// Gives the account another name (1 to `USER_NAME_MAX` characters) and tells the platform.
    pub fn set_display_name(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > USER_NAME_MAX {
            self.error = Some(trf("The name must be 1 to {} characters", &[&USER_NAME_MAX.to_string()]).to_string());
            return;
        }
        if self.user().is_some_and(|u| u.display_name == name) {
            return;
        }
        self.update_phone("PATCH", "/api/me".into(), Some(json!({ "display_name": name })));
    }

    /// Makes the picture in this file the account's picture: cut to a square, sent to the platform, shown here
    /// once it is accepted (the platform gives it an address everyone in a team can fetch it from).
    pub fn set_avatar_file(&mut self, file: PathBuf) {
        if self.phone_busy || !self.is_signed_in() {
            return;
        }
        self.error = None;
        self.phone_busy = true;
        let (net, token) = (self.net.clone(), self.saved.token.clone());
        std::thread::spawn(move || {
            let result = prepare_avatar(&file).and_then(|png| {
                let body = json!({ "data": base64_of(&png) });
                match request(&net.base, "PUT", "/api/me/avatar", Some(&token), Some(&body)) {
                    Ok(r) if r.status == 200 => serde_json::from_value::<User>(r.body["user"].clone()).map_err(|_| tr("The platform sent an answer this version does not understand").to_string()),
                    Ok(r) => Err(api_error(&r)),
                    Err(message) => Err(message),
                }
            });
            net.send(Msg::Profile { token, result });
        });
    }

    /// Puts back the picture the account came with (from GitHub or Google, kept by the platform).
    pub fn reset_avatar(&mut self) {
        self.update_phone("DELETE", "/api/me/avatar".into(), None);
    }

    /// Takes GitHub or Google off the account (not when it is the only way to sign in: the platform refuses).
    pub fn remove_provider(&mut self, provider: Provider) {
        self.update_phone("DELETE", format!("/api/me/identities/{}", provider.id()), None);
    }

    /// Adds GitHub or Google to the signed-in account: the provider's page opens in the browser (the window does
    /// it, see `take_open_url`) and the platform is asked until the user is done there.
    pub fn bind_provider(&mut self, provider: Provider) {
        if !self.is_signed_in() {
            return;
        }
        let attempt = self.begin(Busy::Bind(provider));
        let (net, token, current) = (self.net.clone(), self.saved.token.clone(), self.attempt.clone());
        std::thread::spawn(move || {
            let fail = |message: String| net.send(Msg::Bound { attempt, result: Err(message) });
            let started = match request(&net.base, "POST", &format!("/api/me/identities/{}/start", provider.id()), Some(&token), Some(&json!({ "web": false }))) {
                Ok(r) if r.status == 200 => r,
                Ok(r) => return fail(api_error(&r)),
                Err(message) => return fail(message),
            };
            let (Some(login_id), Some(url)) = (started.body["login_id"].as_str(), started.body["url"].as_str()) else {
                return fail(tr("The platform sent an answer this version does not understand").to_string());
            };
            net.send(Msg::Url { attempt, url: url.to_string() });
            let begun = Instant::now();
            let mut failures = 0;
            while current.load(Ordering::SeqCst) == attempt && begun.elapsed() < BROWSER_WAIT {
                std::thread::sleep(POLL_EVERY);
                if current.load(Ordering::SeqCst) != attempt {
                    return;
                }
                match request(&net.base, "POST", "/api/me/identities/poll", Some(&token), Some(&json!({ "login_id": login_id }))) {
                    Ok(r) if r.status == 200 => {
                        failures = 0;
                        match r.body["status"].as_str() {
                            Some("pending") => {}
                            Some("ok") => {
                                return match serde_json::from_value::<User>(r.body["user"].clone()) {
                                    Ok(user) => net.send(Msg::Bound { attempt, result: Ok(user) }),
                                    Err(_) => fail(tr("The platform sent an answer this version does not understand").to_string()),
                                };
                            }
                            _ => return fail(r.body["message"].as_str().map(str::to_string).unwrap_or_else(|| tr("Binding failed").to_string())),
                        }
                    }
                    Ok(r) => return fail(api_error(&r)),
                    Err(message) => {
                        failures += 1;
                        if failures >= POLL_FAILURES {
                            return fail(message);
                        }
                    }
                }
            }
            if current.load(Ordering::SeqCst) == attempt {
                fail(tr("Sign-in timed out").to_string());
            }
        });
    }

    /// A phone number is being bound or removed.
    pub fn is_updating_phone(&self) -> bool {
        self.phone_busy
    }

    /// The number a code was asked for and the seconds until another may be asked for (0 when now).
    pub fn code_wait(&self) -> Option<(&str, u64)> {
        let (phone, until) = self.code.as_ref()?;
        Some((phone.as_str(), until.saturating_duration_since(Instant::now()).as_secs_f64().ceil() as u64))
    }

    /// A request for a code is on its way.
    pub fn is_sending_code(&self) -> bool {
        self.code_sending
    }

    /// Opens the provider's page in the browser (the window does it, see `take_open_url`) and waits
    /// for the user to finish there.
    pub fn sign_in_browser(&mut self, provider: Provider) {
        let attempt = self.begin(Busy::Browser(provider));
        let device = device_info(&self.saved.client_key, &self.saved.previous_client_key, &self.identity().public, self.device_name());
        let net = self.net.clone();
        let current = self.attempt.clone();
        std::thread::spawn(move || {
            let started = match request(&net.base, "POST", "/api/auth/oauth/start", None, Some(&json!({ "provider": provider.id() }))) {
                Ok(r) if r.status == 200 => r,
                Ok(r) => return net.send(Msg::Failed { attempt, message: api_error(&r) }),
                Err(message) => return net.send(Msg::Failed { attempt, message }),
            };
            let (Some(login_id), Some(url)) = (started.body["login_id"].as_str(), started.body["url"].as_str()) else {
                return net.send(Msg::Failed { attempt, message: tr("The platform sent an answer this version does not understand").to_string() });
            };
            net.send(Msg::Url { attempt, url: url.to_string() });
            let begun = Instant::now();
            let mut failures = 0;
            while current.load(Ordering::SeqCst) == attempt && begun.elapsed() < BROWSER_WAIT {
                std::thread::sleep(POLL_EVERY);
                if current.load(Ordering::SeqCst) != attempt {
                    return;
                }
                let body = json!({ "login_id": login_id, "device": device });
                match request(&net.base, "POST", "/api/auth/oauth/poll", None, Some(&body)) {
                    Ok(r) if r.status == 200 => {
                        failures = 0;
                        match r.body["status"].as_str() {
                            Some("pending") => {}
                            Some("ok") => {
                                return match parse_signed(&r.body) {
                                    Some(signed) => net.send(Msg::Signed { attempt, signed }),
                                    None => net.send(Msg::Failed { attempt, message: tr("The platform sent an answer this version does not understand").to_string() }),
                                };
                            }
                            _ => {
                                let message = r.body["message"].as_str().map(str::to_string).unwrap_or_else(|| tr("Sign-in failed").to_string());
                                return net.send(Msg::Failed { attempt, message });
                            }
                        }
                    }
                    Ok(r) => return net.send(Msg::Failed { attempt, message: api_error(&r) }),
                    Err(message) => {
                        failures += 1;
                        if failures >= POLL_FAILURES {
                            return net.send(Msg::Failed { attempt, message });
                        }
                    }
                }
            }
            if current.load(Ordering::SeqCst) == attempt {
                net.send(Msg::Failed { attempt, message: tr("Sign-in timed out").to_string() });
            }
        });
    }

    /// Gives up the sign-in that is running.
    pub fn cancel(&mut self) {
        self.attempt.fetch_add(1, Ordering::SeqCst);
        self.busy = Busy::Idle;
        self.open_url = None;
    }

    /// Signs out here at once; the platform is told in the background (the token dies either way
    /// when it expires).
    pub fn sign_out(&mut self) {
        self.cancel();
        self.stop_link();
        let token = std::mem::take(&mut self.saved.token);
        self.saved.user = None;
        self.saved.device_id.clear();
        self.saved.avatar_cached_for.clear();
        // the pinned devices are the previous account's
        self.saved.peers.clear();
        self.code = None;
        self.phone_busy = false;
        self.forget_roles();
        self.avatar = None;
        self.avatar_gen += 1;
        self.error = None;
        let _ = std::fs::remove_file(self.avatar_file());
        self.save();
        if !token.is_empty() {
            let base = self.net.base.clone();
            std::thread::spawn(move || {
                let _ = request(&base, "POST", "/api/auth/logout", Some(&token), None);
            });
        }
    }

    fn begin(&mut self, busy: Busy) -> u64 {
        self.error = None;
        self.open_url = None;
        self.busy = busy;
        self.attempt.fetch_add(1, Ordering::SeqCst) + 1
    }

    // ------------------------------------------------------------ background

    /// Takes in what the threads have reported. Call it every frame; cheap when there is nothing.
    pub fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Url { attempt, url } if attempt == self.attempt.load(Ordering::SeqCst) => self.open_url = Some(url),
                Msg::Signed { attempt, signed } if attempt == self.attempt.load(Ordering::SeqCst) => {
                    self.saved.token = signed.token;
                    self.saved.device_id = signed.device_id;
                    self.saved.user = Some(signed.user);
                    self.presets_gen += 1;
                    self.saved.avatar_cached_for.clear();
                    self.busy = Busy::Idle;
                    self.error = None;
                    self.avatar = None;
                    self.avatar_gen += 1;
                    self.save();
                    self.load_avatar();
                    self.start_link();
                    if !self.saved.device_icon.is_empty() {
                        self.patch_device(json!({"device_icon": self.saved.device_icon}));
                    }
                }
                Msg::Failed { attempt, message } if attempt == self.attempt.load(Ordering::SeqCst) => {
                    self.busy = Busy::Idle;
                    self.error = Some(message);
                }
                Msg::Me { token, user } if token == self.saved.token => {
                    let new_picture = self.saved.user.as_ref().map(|u| &u.avatar_url) != Some(&user.avatar_url);
                    self.saved.user = Some(user);
                    self.save();
                    if new_picture {
                        self.load_avatar();
                    }
                }
                Msg::Expired { token } if !token.is_empty() && token == self.saved.token => {
                    self.sign_out();
                    self.error = Some(tr("Your sign-in expired. Please sign in again.").to_string());
                }
                Msg::Avatar { url, avatar } if self.user().and_then(|u| u.avatar_url.as_deref()) == Some(url.as_str()) => {
                    self.avatar = Some(Arc::new(avatar));
                    self.avatar_gen += 1;
                }
                Msg::Presets { token, list } if token == self.saved.token => self.on_presets(list),
                Msg::Code { phone, result } => {
                    self.code_sending = false;
                    match result {
                        Ok(seconds) => self.code = Some((phone, Instant::now() + Duration::from_secs(seconds))),
                        Err(message) => self.error = Some(message),
                    }
                }
                Msg::Profile { token, result } if token == self.saved.token => {
                    self.phone_busy = false;
                    match result {
                        Ok(user) => {
                            let new_picture = self.saved.user.as_ref().map(|u| &u.avatar_url) != Some(&user.avatar_url);
                            self.saved.user = Some(user);
                            self.code = None;
                            self.save();
                            if new_picture {
                                self.load_avatar();
                            }
                        }
                        Err(message) => self.error = Some(message),
                    }
                }
                Msg::Bound { attempt, result } if attempt == self.attempt.load(Ordering::SeqCst) => {
                    self.busy = Busy::Idle;
                    match result {
                        Ok(user) => {
                            self.saved.user = Some(user);
                            self.save();
                        }
                        Err(message) => self.error = Some(message),
                    }
                }
                Msg::Link { token, event } if token == self.saved.token => self.on_link(event),
                Msg::AvatarCached { url } => {
                    self.saved.avatar_cached_for = url;
                    self.save();
                }
                _ => {} // from a sign-in that was cancelled or replaced
            }
        }
    }

    pub(crate) fn take_direct_events(&mut self) -> Vec<DirectEvent> {
        std::mem::take(&mut self.direct_events)
    }

    pub(crate) fn take_team_events(&mut self) -> Vec<String> {
        std::mem::take(&mut self.team_events)
    }

    fn start_link(&mut self) {
        self.stop_link();
        self.link_stop = Some(link::spawn(self.net.clone(), self.saved.token.clone()));
    }

    fn stop_link(&mut self) {
        if let Some(stop) = self.link_stop.take() {
            stop.notify_one();
        }
        self.team_events.clear();
        self.direct_events.clear();
        self.link_online = false;
        self.devices.clear();
        self.incoming.clear();
    }

    fn on_link(&mut self, event: link::Event) {
        match event {
            link::Event::MeChanged => self.check_token(),
            link::Event::PresetsChanged => {
                self.fetch_presets();
            }
            link::Event::Connected => {
                self.link_online = true;
                self.fetch_presets();
                // Reconcile changes missed while the socket was down.
                self.team_events.push(String::new());
            }
            link::Event::Direct(event) => self.direct_events.push(event),
            link::Event::TeamsChanged(body) => {
                self.direct_events.push(DirectEvent::Sync);
                self.team_events.push(body);
            }
            link::Event::Disconnected => {
                self.link_online = false;
                // without the socket nothing tells which computer is up: do not show a stale "online" until the next snapshot
                for device in &mut self.devices {
                    device.online = false;
                }
            }
            link::Event::Hello(devices) => {
                // The server has now registered the socket, so a snapshot closes the reconnect gap.
                self.direct_events.push(DirectEvent::Online);
                self.on_link(link::Event::Devices(devices));
            }
            link::Event::Devices(mut devices) => {
                if let Some(d) = devices.iter_mut().find(|d| d.id == self.saved.device_id) {
                    d.device_icon.clone_from(&self.saved.device_icon);
                }
                self.devices = devices;
            }
            link::Event::Presence { id, online } => match self.devices.iter_mut().find(|d| d.id == id) {
                Some(device) => device.online = online,
                None => self.fetch_devices(), // one we have not heard of: bound just now
            },
            link::Event::Changed => self.fetch_devices(),
            link::Event::Incoming(request) => self.incoming.push(request),
        }
    }

    /// Reads the device list again.
    fn fetch_devices(&self) {
        let token = self.saved.token.clone();
        let net = self.net.clone();
        std::thread::spawn(move || {
            if let Ok(r) = request(&net.base, "GET", "/api/devices", Some(&token), None) {
                if let Ok(devices) = serde_json::from_value::<Vec<Device>>(r.body["devices"].clone()) {
                    net.send(Msg::Link { token, event: link::Event::Devices(devices) });
                }
            }
        });
    }

    /// Asks the platform whether the saved token still works, and refreshes the profile.
    fn check_token(&self) {
        let icon = self.saved.device_icon.clone();
        let token = self.saved.token.clone();
        let net = self.net.clone();
        let (device, public) = (self.saved.device_id.clone(), self.identity().public.clone());
        std::thread::spawn(move || match request(&net.base, "GET", "/api/me", Some(&token), None) {
            Ok(r) if r.status == 200 => {
                // a sign-in made by an older app registered no key: the platform needs this one so the other devices can reach us
                // and an app that was updated since: the platform still lists the version it signed in with
                if !device.is_empty() {
                    let mut patch = serde_json::Map::new();
                    if r.body["device"]["public_key"].as_str() != Some(public.as_str()) {
                        patch.insert("public_key".into(), json!(public));
                    }
                    if r.body["device"]["app_version"].as_str() != Some(env!("CARGO_PKG_VERSION")) {
                        patch.insert("app_version".into(), json!(env!("CARGO_PKG_VERSION")));
                    }
                    if r.body["device"]["device_icon"].as_str().unwrap_or_default() != icon {
                        patch.insert("device_icon".into(), json!(icon));
                    }
                    if !patch.is_empty() {
                        let _ = request(&net.base, "PATCH", &format!("/api/devices/{device}"), Some(&token), Some(&Value::Object(patch)));
                    }
                }
                if let Ok(user) = serde_json::from_value::<User>(r.body["user"].clone()) {
                    net.send(Msg::Me { token, user });
                }
            }
            Ok(r) if r.status == 401 => net.send(Msg::Expired { token }),
            _ => {} // offline or the platform is down: stay signed in
        });
    }

    fn avatar_file(&self) -> PathBuf {
        self.path.with_extension("avatar")
    }

    /// Loads the picture: from the cache file when it is the same address, else from the web.
    fn load_avatar(&self) {
        let Some(url) = self.user().and_then(|u| u.avatar_url.clone()).filter(|u| picture_address_ok(u)) else {
            return;
        };
        let cache = self.avatar_file();
        if let Some(small) = github_thumbnail(&url) {
            let path = self.path.with_extension(format!("github.{:x}.avatar", Sha256::digest(url.as_bytes())));
            let legacy = (self.saved.avatar_cached_for == url).then_some(cache);
            let net = self.net.clone();
            std::thread::spawn(move || {
                load_github_avatar(&path, legacy.as_deref(), &small, &url, download, |avatar| {
                    net.send(Msg::Avatar { url: url.clone(), avatar });
                });
            });
            return;
        }
        if url.starts_with("https://www.gravatar.com/avatar/") {
            let net = self.net.clone();
            let legacy = (self.saved.avatar_cached_for == url).then_some(cache);
            let token = self.saved.token.clone();
            let path = gravatar_file(&self.path, &url);
            std::thread::spawn(move || {
                load_gravatar(&path, legacy.as_deref(), &net.base, &token, &url, || download(&url), |avatar| {
                    net.send(Msg::Avatar { url: url.clone(), avatar });
                });
            });
            return;
        }
        let cached = self.saved.avatar_cached_for == url;
        let net = self.net.clone();
        std::thread::spawn(move || {
            if cached {
                if let Some(avatar) = std::fs::read(&cache).ok().and_then(|b| decode_avatar(&b)) {
                    return net.send(Msg::Avatar { url, avatar });
                }
            }
            let Some(bytes) = download(&url) else { return };
            let Some(avatar) = decode_avatar(&bytes) else { return };
            if std::fs::write(&cache, &bytes).is_ok() {
                let _ = net.tx.send(Msg::AvatarCached { url: url.clone() });
            }
            net.send(Msg::Avatar { url, avatar });
        });
    }

    fn save(&self) {
        if let Err(e) = write_private(&self.path, &serde_json::to_vec(&self.saved).unwrap_or_default()) {
            eprintln!("cannot save {}: {e}", self.path.display());
        }
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        if let Some(stop) = self.link_stop.take() {
            stop.notify_one();
        }
    }
}

/// Atomic, owner-only on Unix (the file holds the platform token).
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(tmp, path)
}

// ------------------------------------------------------------------ network

pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) body: Value,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(CALL_TIMEOUT)).http_status_as_error(false).build().into()
}

/// One call to the platform. `Err` is a sentence for the user (the platform could not be reached);
/// an answer with an error status is an `Ok` the caller reads.
pub(crate) fn request(base: &str, method: &str, path: &str, token: Option<&str>, body: Option<&Value>) -> Result<Reply, String> {
    let mut builder = ureq::http::Request::builder().method(method).uri(format!("{base}{path}")).header("Accept", "application/json");
    if let Some(token) = token {
        builder = builder.header("Authorization", format!("Bearer {token}"));
    }
    let request = match body {
        Some(body) => builder.header("Content-Type", "application/json").body(body.to_string()),
        None => builder.body(String::new()),
    }
    .map_err(|_| tr("Cannot reach the platform").to_string())?;
    let mut response = agent().run(request).map_err(|_| tr("Cannot reach the platform").to_string())?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().map_err(|_| tr("Cannot reach the platform").to_string())?;
    Ok(Reply { status, body: serde_json::from_str(&text).unwrap_or(Value::Null) })
}

/// The platform's complaint, in the user's language where it is a known one.
pub(crate) fn api_error(r: &Reply) -> String {
    match r.body["error"].as_str().unwrap_or("") {
        "rate_limited" => tr("Too many attempts. Try again in a few minutes.").to_string(),
        "provider_disabled" => tr("This sign-in method is not set up on the platform").to_string(),
        "device_limit" => tr("This account has too many devices. Remove one on the platform first.").to_string(),
        "phone_taken" => tr("This phone number belongs to another account").to_string(),
        "last_login_method" => tr("It is the only way you can sign in, so it cannot be removed").to_string(),
        "code_invalid" => tr("The code is wrong or has expired").to_string(),
        "too_soon" => tr("A code was just sent. Wait a minute before asking for another.").to_string(),
        "phone_disabled" => tr("Signing in with a phone number is not set up on the platform").to_string(),
        "sms_failed" => tr("The code could not be sent. Try again later.").to_string(),
        "device_offline" => tr("That device is offline").to_string(),
        "no_device_key" => tr("Both devices need the current version of the app to be controlled remotely").to_string(),
        _ => match r.body["message"].as_str() {
            Some(m) if !m.is_empty() => m.to_string(),
            _ => format!("{} ({})", tr("The platform refused the request"), r.status),
        },
    }
}

fn parse_signed(body: &Value) -> Option<Signed> {
    Some(Signed {
        token: body["token"].as_str().filter(|t| !t.is_empty())?.to_string(),
        user: serde_json::from_value(body["user"].clone()).ok()?,
        device_id: body["device"]["id"].as_str().unwrap_or("").to_string(),
    })
}

/// What this computer tells the platform about itself when it signs in.
fn device_info(client_key: &str, previous_client_key: &str, public_key: &str, name: &str) -> Value {
    json!({
        "client_key": client_key,
        "previous_client_key": (!previous_client_key.is_empty()).then_some(previous_client_key),
        "name": name,
        "platform": std::env::consts::OS,
        "app_version": env!("CARGO_PKG_VERSION"),
        "kind": "client",
        "public_key": public_key,
    })
}

/// The longest name a user can give this computer, in characters.
pub const DEVICE_NAME_MAX: usize = 15;

/// Looked up once (it may run a program); `load` warms it on a thread so a frame never waits.
fn machine_name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(look_up_machine_name)
}

fn look_up_machine_name() -> String {
    let from_env = ["HOSTNAME", "COMPUTERNAME"].iter().find_map(|k| std::env::var(k).ok()).filter(|v| !v.trim().is_empty());
    let name = from_env
        .or_else(|| {
            let out = std::process::Command::new("hostname").output().ok()?;
            String::from_utf8(out.stdout).ok().filter(|v| !v.trim().is_empty())
        })
        .unwrap_or_else(|| "V9 Code".to_string());
    let name = name.trim().trim_end_matches(".local").trim().to_string();
    name.chars().take(100).collect()
}

// A separate file per address survives sign-out without relying on session metadata.
fn gravatar_file(account: &Path, url: &str) -> PathBuf {
    account.with_extension(format!("gravatar.{:x}.avatar", Sha256::digest(url.as_bytes())))
}

fn load_gravatar(
    path: &Path,
    legacy: Option<&Path>,
    base: &str,
    token: &str,
    url: &str,
    fetch: impl FnOnce() -> Option<Vec<u8>>,
    show: impl Fn(Avatar),
) {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use image::ImageEncoder;
    const ENDPOINT: &str = "/api/me/gravatar";
    let mut local = None;
    for source in std::iter::once(path).chain(legacy) {
        let Ok(bytes) = std::fs::read(source) else { continue };
        let Some(avatar) = decode_avatar(&bytes) else { continue };
        if source != path {
            let _ = write_private(path, &bytes);
        }
        local = Some(avatar.rgba.clone());
        show(avatar);
        break;
    }

    let upload = |pixels: &[u8]| {
        let body = json!({"url": url, "rgba": STANDARD.encode(pixels)});
        let _ = request(base, "PUT", ENDPOINT, Some(token), Some(&body));
    };
    let mut synced = None;
    let side = AVATAR_PX as usize;
    if let Ok(reply) = request(base, "GET", ENDPOINT, Some(token), None) {
        if reply.status == 404 {
            // Seed the platform from a previous installation even when Gravatar is down.
            if let Some(pixels) = local {
                upload(&pixels);
                synced = Some(pixels);
            }
        } else if reply.status == 200 && reply.body["url"].as_str() == Some(url) {
            if let Some(rgba) = reply.body["rgba"].as_str().and_then(|s| STANDARD.decode(s).ok()).filter(|p| p.len() == side * side * 4) {
                synced = Some(rgba.clone());
                if local.as_ref() != Some(&rgba) {
                    let mut png = Vec::new();
                    if image::codecs::png::PngEncoder::new(&mut png).write_image(&rgba, AVATAR_PX, AVATAR_PX, image::ExtendedColorType::Rgba8).is_ok() {
                        let _ = write_private(path, &png);
                    }
                    show(Avatar { size: [side, side], rgba });
                }
            }
        }
    }

    let Some(bytes) = fetch() else { return };
    let Some(avatar) = decode_avatar(&bytes) else { return };
    let _ = write_private(path, &bytes);
    let pixels = avatar.rgba.clone();
    show(avatar);
    if synced.as_ref() != Some(&pixels) {
        upload(&pixels);
    }
}

/// Pictures come over https; plain http only from this computer (the platform's test servers).
fn picture_address_ok(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:")
}

fn github_thumbnail(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://avatars.githubusercontent.com/u/")?;
    let id = rest.split('?').next()?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let sep = if rest.contains('?') { '&' } else { '?' };
    Some(format!("{url}{sep}s={}", AVATAR_PX * 2))
}

fn load_github_avatar(
    path: &Path, legacy: Option<&Path>, small: &str, url: &str,
    fetch: impl Fn(&str) -> Option<Vec<u8>>, show: impl Fn(Avatar),
) {
    for file in std::iter::once(path).chain(legacy) {
        if let Ok(bytes) = std::fs::read(file) {
            if let Some(avatar) = decode_avatar(&bytes) {
                show(avatar);
                break;
            }
        }
    }
    for address in [small, url] {
        let Some(bytes) = fetch(address) else { continue };
        let Some(avatar) = decode_avatar(&bytes) else { continue };
        let _ = write_private(path, &bytes);
        show(avatar);
        break;
    }
}

pub(crate) fn teammate_picture(url: &str) -> Option<Avatar> {
    if !url.starts_with("https://") { return None; }
    github_thumbnail(url).and_then(|small| download(&small)).and_then(|b| decode_avatar(&b))
        .or_else(|| download(url).and_then(|b| decode_avatar(&b)))
}

fn download(url: &str) -> Option<Vec<u8>> {
    let mut response = agent().get(url).config().timeout_global(Some(Duration::from_secs(60))).build().call().ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.body_mut().with_config().limit(AVATAR_MAX_BYTES).read_to_vec().ok()
}

fn base64_of(bytes: &[u8]) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    STANDARD.encode(bytes)
}

/// The picture in a file as a square JPEG of at most `AVATAR_UPLOAD_MAX` bytes, cut from its middle: made smaller
/// (in size, then in quality) until it fits.
fn prepare_avatar(file: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(file).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > AVATAR_MAX_BYTES {
        return Err(tr("Pick a picture of at most 5 MB").to_string());
    }
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    let image = image::load_from_memory(&bytes).map_err(|_| tr("This is not a picture this app can read").to_string())?;
    for side in [256u32, 192, 128] {
        let square = image.resize_to_fill(side, side, image::imageops::FilterType::Lanczos3).to_rgba8();
        // a JPEG has no transparency: what is clear shows white
        let mut flat = image::RgbImage::new(side, side);
        for (x, y, px) in square.enumerate_pixels() {
            let a = u32::from(px[3]);
            let mix = |c: u8| ((u32::from(c) * a + 255 * (255 - a)) / 255) as u8;
            flat.put_pixel(x, y, image::Rgb([mix(px[0]), mix(px[1]), mix(px[2])]));
        }
        for quality in [88u8, 78, 68, 55, 40] {
            let mut jpeg = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
                .encode_image(&flat)
                .map_err(|e| e.to_string())?;
            if jpeg.len() <= AVATAR_UPLOAD_MAX {
                return Ok(jpeg);
            }
        }
    }
    Err(tr("This picture cannot be made small enough").to_string())
}

/// A square, `AVATAR_PX` on a side: the picture cut from its middle.
fn decode_avatar(bytes: &[u8]) -> Option<Avatar> {
    let image = image::load_from_memory(bytes).ok()?;
    let square = image.resize_to_fill(AVATAR_PX, AVATAR_PX, image::imageops::FilterType::Triangle).to_rgba8();
    Some(Avatar { size: [square.width() as usize, square.height() as usize], rgba: square.into_raw() })
}

#[cfg(test)]
impl Account {
    /// A signed-in account without any network (interface tests).
    pub(crate) fn pretend_signed_in(&mut self, name: &str, avatar: Option<Avatar>) {
        self.saved.token = "v9p_test".into();
        self.saved.user = Some(User { id: 1, email: Some("me@example.com".into()), display_name: name.into(), avatar_url: None, avatar_resettable: false, providers: vec!["github".into()], phone: None, role: "user".into(), allowed_efforts: Vec::new() });
        self.avatar = avatar.map(Arc::new);
        self.avatar_gen += 1;
    }

    /// A provider is being added, the browser is open on its page (interface tests).
    pub(crate) fn pretend_binding(&mut self, provider: Provider) {
        self.busy = Busy::Bind(provider);
    }

    /// An administrator limited the efforts this account may pick (interface tests).
    pub(crate) fn pretend_limits(&mut self, efforts: &[&str]) {
        if let Some(user) = self.saved.user.as_mut() {
            user.allowed_efforts = efforts.iter().map(|s| s.to_string()).collect();
        }
    }

    /// The account signs in with this (masked) phone number (interface tests).
    pub(crate) fn pretend_presets(&mut self, list: Vec<Preset>) {
        self.on_presets(list);
    }

    pub(crate) fn pretend_phone(&mut self, masked: &str) {
        if let Some(user) = self.saved.user.as_mut() {
            user.phone = Some(masked.into());
        }
    }

    /// A code was just sent to `phone`, and another may be asked for in `seconds` (interface tests).
    pub(crate) fn pretend_code(&mut self, phone: &str, seconds: u64) {
        self.code = Some((phone.into(), Instant::now() + Duration::from_secs(seconds)));
    }

    /// Points this account at a platform that is not there, so that nothing a test does leaves the computer.
    pub(crate) fn pretend_platform(&mut self, base: &str) {
        self.net.base = base.into();
    }

    /// The device list and connection state the platform would have reported (interface tests).
    pub(crate) fn pretend_devices(&mut self, this_device: &str, online: bool, devices: Vec<Device>) {
        self.saved.device_id = this_device.into();
        self.link_online = online;
        self.devices = devices;
    }
}

#[cfg(test)]
mod tests;
