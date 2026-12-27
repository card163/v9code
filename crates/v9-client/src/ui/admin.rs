//! What the platform gives a user in the window: the connections it provides (picked in Connections) and the
//! reasoning efforts an administrator allows. Administrators manage both on the platform's web page.

use super::*;

/// Whether `list` (what an administrator allows) lets this option through: by value or by name, any case.
fn listed(list: &[String], o: &v9_core::acp::ChoiceOption) -> bool {
    list.iter().any(|a| a.eq_ignore_ascii_case(&o.value) || a.eq_ignore_ascii_case(&o.name))
}

impl App {
    /// What this user may pick for `kind`, as set by an administrator (only the reasoning effort is limited); empty: anything.
    fn choice_limit(&self, kind: ChoiceKind) -> Vec<String> {
        let Some(u) = self.account.user() else { return Vec::new() };
        match kind {
            ChoiceKind::Effort => u.allowed_efforts.clone(),
            ChoiceKind::Model | ChoiceKind::Mode => Vec::new(),
        }
    }

    /// The options of `c` the user may pick. A limit that matches none of them is ignored rather than leaving nothing.
    pub(super) fn limited(&self, kind: ChoiceKind, c: &v9_core::acp::Choice) -> v9_core::acp::Choice {
        let list = self.choice_limit(kind);
        let mut out = c.clone();
        if !list.is_empty() && c.options.iter().any(|o| listed(&list, o)) {
            out.options.retain(|o| listed(&list, o));
        }
        out
    }

    /// Whether the user may pick `value` among `options`.
    pub(super) fn allows(&self, kind: ChoiceKind, options: &[v9_core::acp::ChoiceOption], value: &str) -> bool {
        let list = self.choice_limit(kind);
        if list.is_empty() || !options.iter().any(|o| listed(&list, o)) {
            return true;
        }
        options.iter().any(|o| o.value == value && listed(&list, o))
    }

    /// A thread whose model or effort is one the user may not pick is moved to the first one allowed. Once per
    /// value, so an agent that refuses is not asked again and again.
    pub(super) fn enforce_choice_limits(&mut self) {
        let Some(id) = self.state.selected.clone() else { return };
        if self.restoring.contains_key(&id) {
            return;
        }
        let Some(t) = self.state.thread(&id).filter(|t| t.live) else { return };
        for kind in [ChoiceKind::Effort] {
            let Some(c) = t.choices.get(kind) else { continue };
            if self.allows(kind, &c.options, &c.current) {
                continue;
            }
            let Some(first) = self.limited(kind, c).options.into_iter().next() else { continue };
            if self.enforced.insert((id.clone(), format!("{kind:?}:{}", c.current))) {
                self.apply(Action::SetChoice { thread: id, kind, via: c.via.clone(), value: first.value });
                return; // the agent answers with new options: the next one is looked at then
            }
        }
    }

    /// Keeps the connections that came from the platform in step with its list: new address, token, name and
    /// agent are taken over, and a connection the platform no longer offers is removed.
    pub(super) fn sync_presets(&mut self) {
        if self.presets_seen == self.account.presets_gen() || !self.account.presets_known() {
            return;
        }
        self.presets_seen = self.account.presets_gen();
        let list = self.account.presets().to_vec();
        let mut gone = Vec::new();
        for c in self.state.connections.iter_mut().filter(|c| c.is_preset()) {
            let found = list.iter().find(|p| Some(p.id) == c.preset);
            let Some((address, token)) = c.preset.and_then(|id| self.account.relay(id)).filter(|_| found.is_some()) else {
                if found.is_none() {
                    gone.push(c.id.clone());
                }
                continue;
            };
            let p = found.unwrap();
            // the address is the platform's relay and the token this sign-in's own: nothing of the proxy
            if c.name != p.name || c.address != address || c.token != token || c.agent != p.agent {
                c.name = p.name.clone();
                c.address = address;
                c.token = token;
                c.agent = p.agent.clone();
                self.dirty = true;
            }
        }
        for id in gone {
            self.state.delete_connection(&id);
            self.dirty = true;
        }
    }

    /// The platform's connections that were not added yet, each with an Add button. No address, no token.
    pub(super) fn platform_connections(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let offered: Vec<_> = self.account.presets().iter().filter(|o| !self.state.connections.iter().any(|c| c.preset == Some(o.id))).cloned().collect();
        if offered.is_empty() {
            return;
        }
        ui.add_space(18.0);
        ui.label(RichText::new(tr("Provided by the platform")).size(14.0).bold());
        ui.add_space(3.0);
        ui.label(RichText::new(tr("Ready to use: pick one to add it. Its address cannot be seen or changed.")).small().color(p.weak));
        ui.add_space(8.0);
        let mut add = None;
        for o in &offered {
            row_frame(ui, p, |ui| {
                split_row(
                    ui,
                    0.7,
                    |ui| {
                        ui.horizontal(|ui| {
                            let brand = icons::Brand::detect(&[o.agent.as_str(), o.name.as_str()]);
                            let (r, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
                            icons::paint_brand(ui.painter(), brand, r.center(), 20.0, p.text);
                            ui.add_space(6.0);
                            ui.label(RichText::new(&o.name).size(14.0));
                        });
                    },
                    |ui| {
                        if dialog_button(ui, tr("Add"), true).clicked() {
                            add = Some(o.clone());
                        }
                    },
                );
            });
        }
        if let Some(o) = add {
            if let Some((address, token)) = self.account.relay(o.id) {
                self.state.connections.push(Connection { id: new_id(), name: o.name, address, token, agent: o.agent, preset: Some(o.id) });
                self.dirty = true;
            }
        }
    }
}
