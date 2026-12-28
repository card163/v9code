//! What the platform gives every user: the connections it provides. The administrators' side (users, those
//! connections, what each user may pick) is the platform's web page; this app only reads what it is given.

use super::*;

/// A connection the platform provides, with the address and the token of the proxy: the client keeps it (in its
/// database, like the connections the user adds) and connects to the proxy itself. A platform that has not been
/// updated sends neither; the connection then goes through the platform's relay (see [`Account::relay`]).
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Preset {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub token: String,
}

impl Account {
    /// Where to connect for `preset`: the proxy itself when the platform said where, else the platform's relay.
    pub fn endpoint(&self, preset: &Preset) -> Option<(String, String)> {
        if !preset.address.trim().is_empty() && !preset.token.is_empty() {
            return Some((preset.address.trim().to_string(), preset.token.clone()));
        }
        self.relay(preset.id)
    }
}

impl Account {
    /// The connections the platform offers.
    pub fn presets(&self) -> &[Preset] {
        &self.presets
    }

    /// Changes whenever the list was read again.
    pub fn presets_gen(&self) -> u64 {
        self.presets_gen
    }

    /// True once the list has been read since signing in (an empty list is then a real answer).
    pub fn presets_known(&self) -> bool {
        self.presets_known
    }

    /// Where a connection of the platform is reached through the platform's relay (the way of clients before
    /// the platform sent addresses): the relay's address and this sign-in's token.
    pub fn relay(&self, preset: u64) -> Option<(String, String)> {
        self.is_signed_in().then(|| (link::relay_url(&self.net.base, preset), self.saved.token.clone()))
    }

    pub(super) fn fetch_presets(&self) {
        if !self.is_signed_in() {
            return;
        }
        let token = self.saved.token.clone();
        let net = self.net.clone();
        std::thread::spawn(move || {
            if let Ok(r) = request(&net.base, "GET", "/api/presets", Some(&token), None) {
                if r.status == 200 {
                    if let Ok(list) = serde_json::from_value::<Vec<Preset>>(r.body["presets"].clone()) {
                        net.send(Msg::Presets { token, list });
                    }
                }
            }
        });
    }

    pub(super) fn on_presets(&mut self, list: Vec<Preset>) {
        self.presets_known = true;
        if self.presets != list {
            self.presets = list;
            self.presets_gen += 1;
        }
    }

    pub(super) fn forget_roles(&mut self) {
        self.presets.clear();
        self.presets_known = false;
        self.presets_gen += 1;
    }
}
