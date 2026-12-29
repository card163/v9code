//! The address book: the people of the user's teams in one searchable list, each with a remark and other names the
//! user knows them by, so that "Z.pefei" finds the person called "pefei" (or whatever the user noted). From a row the
//! private chat opens. Bots search it too (`find_person`).

use super::*;
use crate::model::ContactNote;

/// One person of the book.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Person {
    pub id: u64,
    pub name: String,
    pub teams: Vec<String>,
    pub picture: Option<String>,
    /// A private chat can be opened with them (they are among the contacts of the chat).
    pub can_chat: bool,
    pub remark: String,
    pub aliases: Vec<String>,
}

/// How a name is compared: lower case, letters and digits only ("Z.pefei" is "zpefei").
fn plain(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn in_order(needle: &str, hay: &str) -> bool {
    let mut it = hay.chars();
    needle.chars().all(|n| it.any(|h| h == n))
}

/// How well `query` names `text`: 0 for not at all.
fn score_text(query: &str, text: &str) -> u32 {
    let (q, t) = (plain(query), plain(text));
    if q.is_empty() || t.is_empty() {
        return 0;
    }
    if q == t {
        100
    } else if t.starts_with(&q) {
        80
    } else if t.contains(&q) {
        65
    // "Z.pefei" for a person called "pefei": what they are called is in what was asked
    } else if t.chars().count() >= 3 && q.contains(&t) {
        60
    } else if q.chars().count() >= 3 && in_order(&q, &t) {
        30
    } else {
        0
    }
}

/// The people that `query` may mean, best first: (person, score, what matched).
pub(super) fn find_people(people: &[Person], query: &str) -> Vec<(Person, u32, String)> {
    let mut found: Vec<(Person, u32, String)> = people.iter().filter_map(|p| {
        let mut fields: Vec<(&str, &str)> = vec![("name", p.name.as_str()), ("remark", p.remark.as_str())];
        fields.extend(p.aliases.iter().map(|a| ("alias", a.as_str())));
        let (best, on) = fields.iter().map(|(k, v)| (score_text(query, v), *k)).max_by_key(|(s, _)| *s)?;
        (best > 0).then(|| (p.clone(), best, on.to_string()))
    }).collect();
    found.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.name.cmp(&b.0.name)));
    found
}

impl App {
    /// Everybody the user can reach: the people of the teams, and those of the private chat, with their notes.
    pub(super) fn address_book(&self) -> Vec<Person> {
        let mut out: Vec<Person> = Vec::new();
        for (id, name, teams, picture) in self.teams.people() {
            out.push(Person { id, name, teams, picture, can_chat: false, remark: String::new(), aliases: Vec::new() });
        }
        for c in &self.direct.contacts {
            match out.iter_mut().find(|p| p.id == c.id) {
                Some(p) => {
                    p.can_chat = true;
                    p.picture = c.picture.clone().or(p.picture.take());
                }
                None => out.push(Person { id: c.id, name: c.name.clone(), teams: Vec::new(), picture: c.picture.clone(), can_chat: true, remark: String::new(), aliases: Vec::new() }),
            }
        }
        for p in &mut out {
            if let Some(n) = self.state.contact_notes.iter().find(|n| n.user == p.id) {
                p.remark = n.remark.clone();
                p.aliases = n.aliases.clone();
            }
        }
        out.sort_by(|a, b| plain(&a.remark_or_name()).cmp(&plain(&b.remark_or_name())));
        out
    }

    /// Sets the remark and the other names of a person; both empty takes the note away.
    pub(super) fn note_person(&mut self, user: u64, remark: Option<String>, aliases: Option<Vec<String>>) {
        let mut note = self.state.contact_notes.iter().find(|n| n.user == user).cloned().unwrap_or(ContactNote { user, ..Default::default() });
        if let Some(r) = remark {
            note.remark = r.trim().to_string();
        }
        if let Some(a) = aliases {
            let mut clean: Vec<String> = Vec::new();
            for x in a.iter().map(|x| x.trim()).filter(|x| !x.is_empty()) {
                if !clean.iter().any(|c| c.eq_ignore_ascii_case(x)) {
                    clean.push(x.chars().take(60).collect());
                }
            }
            note.aliases = clean;
        }
        self.state.contact_notes.retain(|n| n.user != user);
        if !note.remark.is_empty() || !note.aliases.is_empty() {
            self.state.contact_notes.push(note);
        }
        self.dirty = true;
        self.save_soon(true);
    }

    /// The agent op: who could `query` be.
    pub(super) fn op_find_person(&self, args: &serde_json::Value) -> Result<serde_json::Value, String> {
        use serde_json::json;
        let query = args["query"].as_str().map(str::trim).filter(|q| !q.is_empty()).ok_or("\"query\" is required")?;
        let book = self.address_book();
        let found = find_people(&book, query);
        let rows: Vec<_> = found.iter().take(10).map(|(p, score, on)| json!({"id": p.id, "name": p.name, "remark": p.remark, "aliases": p.aliases, "teams": p.teams, "matched": on, "score": score, "can_chat": p.can_chat})).collect();
        Ok(json!({
            "query": query, "matches": rows,
            "searched": format!("{} people of the user's teams and private chats (names, remarks and aliases)", book.len()),
            "not_searched": "DingTalk and other outside address books",
            "hint": if found.is_empty() { "nobody matches: ask the user who is meant; once known, save it with set_person_note {user, aliases: [..]}" } else if found.len() > 1 && found[0].1 == found[1].1 { "several people match equally: ask the user which one" } else { "use the id with dm_send / dm_draft (can_chat must be true)" },
        }))
    }

    pub(super) fn op_set_person_note(&mut self, args: &serde_json::Value) -> Result<serde_json::Value, String> {
        let user = args["user"].as_u64().ok_or("\"user\" is required")?;
        if !self.address_book().iter().any(|p| p.id == user) {
            return Err("no such person: see find_person".into());
        }
        let remark = args["remark"].as_str().map(str::to_string);
        let aliases = args["aliases"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>());
        if remark.is_none() && aliases.is_none() {
            return Err("give \"remark\" and/or \"aliases\"".into());
        }
        self.note_person(user, remark, aliases);
        let n = self.state.contact_notes.iter().find(|n| n.user == user);
        Ok(serde_json::json!({"user": user, "remark": n.map(|n| n.remark.clone()).unwrap_or_default(), "aliases": n.map(|n| n.aliases.clone()).unwrap_or_default()}))
    }

    /// The address book page.
    pub(super) fn contacts_panel(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(20);
        let mut chat = None;
        let mut save: Option<(u64, String, String)> = None;
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let book = self.address_book();
            let width = ui.available_width().min(720.0);
            ui.set_max_width(width);
            ui.horizontal(|ui| {
                ui.heading(tr("Address book"));
                ui.label(egui::RichText::new(format!("{}", book.len())).weak());
            });
            ui.add_space(8.0);
            ui.add(egui::TextEdit::singleline(&mut self.contacts_search).hint_text(tr("Search name, remark or alias")).desired_width(f32::INFINITY));
            ui.add_space(10.0);
            let shown: Vec<Person> = if self.contacts_search.trim().is_empty() { book.clone() } else { find_people(&book, &self.contacts_search).into_iter().map(|f| f.0).collect() };
            if shown.is_empty() {
                ui.label(egui::RichText::new(if book.is_empty() { tr("Nobody yet: the people of your teams appear here once you are signed in.") } else { tr("Nobody matches.") }).weak());
            }
            egui::ScrollArea::vertical().id_salt("address_book").auto_shrink([false, false]).show(ui, |ui| {
                for person in &shown {
                    let editing = self.contacts_edit.as_ref().is_some_and(|e| e.0 == person.id);
                    egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(12).inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(38.0, 38.0), egui::Sense::hover());
                            let face = person.picture.as_deref().and_then(|u| self.teams.contact_picture(u));
                            match face {
                                Some(img) => img.fit_to_exact_size(rect.size()).corner_radius(19.0).paint_at(ui, rect),
                                None => widgets::letter_face(ui.painter(), rect, &person.name),
                            }
                            ui.vertical(|ui| {
                                let title = if person.remark.is_empty() { person.name.clone() } else { format!("{} ({})", person.remark, person.name) };
                                ui.label(egui::RichText::new(title).strong());
                                let mut sub = person.teams.join(" · ");
                                if !person.aliases.is_empty() {
                                    if !sub.is_empty() { sub.push_str("  ·  "); }
                                    sub.push_str(&format!("{}: {}", tr("Also called"), person.aliases.join(", ")));
                                }
                                if !sub.is_empty() {
                                    ui.label(egui::RichText::new(sub).small().weak());
                                }
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if person.can_chat && ui.button(tr("Message")).clicked() {
                                    chat = Some(person.id);
                                }
                                if ui.button(if editing { tr("Cancel") } else { tr("Edit") }).clicked() {
                                    self.contacts_edit = if editing { None } else { Some((person.id, person.remark.clone(), person.aliases.join(", "))) };
                                }
                            });
                        });
                        if let Some((id, remark, aliases)) = self.contacts_edit.as_mut().filter(|e| e.0 == person.id) {
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.label(tr("Remark"));
                                ui.add(egui::TextEdit::singleline(remark).desired_width(f32::INFINITY));
                            });
                            ui.horizontal(|ui| {
                                ui.label(tr("Other names"));
                                ui.add(egui::TextEdit::singleline(aliases).hint_text(tr("separated by commas")).desired_width(f32::INFINITY));
                            });
                            if ui.button(tr("Save")).clicked() {
                                save = Some((*id, remark.clone(), aliases.clone()));
                            }
                        }
                    });
                    ui.add_space(6.0);
                }
            });
        });
        if let Some((id, remark, aliases)) = save {
            let list = aliases.split([',', '，', '、']).map(str::to_string).collect();
            self.note_person(id, Some(remark), Some(list));
            self.contacts_edit = None;
        }
        if let Some(id) = chat {
            self.contacts_open = false;
            self.show_peer(ui.ctx(), id);
        }
    }
}

impl Person {
    fn remark_or_name(&self) -> String {
        if self.remark.is_empty() { self.name.clone() } else { self.remark.clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: u64, name: &str, remark: &str, aliases: &[&str]) -> Person {
        Person { id, name: name.into(), teams: vec![], picture: None, can_chat: true, remark: remark.into(), aliases: aliases.iter().map(|a| a.to_string()).collect() }
    }

    #[test]
    fn a_name_is_found_however_it_is_written() {
        let book = vec![person(1, "pefei", "", &[]), person(2, "张鹏飞", "鹏飞", &["Z.pefei"]), person(3, "Alice Wang", "", &[]), person(4, "Peter", "", &[])];
        let ids = |q: &str| find_people(&book, q).iter().map(|f| f.0.id).collect::<Vec<_>>();
        assert_eq!(ids("Z.pefei")[0], 2, "the alias is exact");
        assert!(ids("Z.pefei").contains(&1), "what they are called is in what was asked");
        assert_eq!(ids("alice"), [3]);
        assert_eq!(ids("ALICE WANG"), [3]);
        assert_eq!(ids("鹏飞"), [2]);
        assert_eq!(ids("pet"), [4]);
        assert!(ids("nobody here").is_empty());
        assert!(ids("...").is_empty());
        assert!(ids("ab").is_empty(), "too short to guess");
    }
}
