//! Quota readings and explicitly confirmed reset attempts for each agent connection.

use super::*;
use v9_core::acp::Limit;
use v9_core::link::ProxyLink;
use v9_core::quota::{
    Claim, Offer, Outcome, ResetCredit, ResetGrant, ResetResponse, UsageSnapshot, ACCOUNT_CHANGED,
    MISSING_CLI, SIGN_IN,
};

#[derive(Default)]
pub(super) struct AgentUsage {
    link: Option<ProxyLink>,
    thread: Option<String>,
    started: Option<Instant>,
    snapshot: UsageSnapshot,
    message: Option<(&'static str, bool)>,
    confirm: Option<Offer>,
    pending: Option<Attempt>,
    retrying: bool,
    busy: bool,
}

struct Attempt {
    thread: String,
    claim: Claim,
}

/// The title of a free reset and its detail lines (the flag marks a line that needs attention).
fn grant_lines(grant: &ResetGrant, now: u64) -> (String, Vec<(String, bool)>) {
    let name = grant.title.clone().unwrap_or_else(|| tr("Free reset").to_owned());
    let name = if grant.left > 1 { format!("{name} × {}", grant.left) } else { name };
    let mut lines = Vec::new();
    if let Some(at) = grant.expires_at {
        lines.push((expiry_text(at, now), at <= now));
    }
    if !grant.covers.is_empty() {
        let covers: Vec<String> = grant.covers.iter().map(|c| super::usage::quota_title(c)).collect();
        lines.push((trf("Restores: {}", &[&covers.join(", ")]), false));
    }
    if !grant.usable {
        let why = if grant.needs_limit { "Usable once you reach a limit" } else { "Not usable right now" };
        lines.push((tr(why).into(), false));
    }
    (name, lines)
}

impl App {
    pub(super) fn close_usage_dialogs(&mut self) {
        for usage in self.agent_usage.values_mut() {
            usage.confirm = None;
        }
    }
}

/// "2026-12-25 15:59" on the local clock.
pub(super) fn local_stamp(at: u64) -> String {
    let local = (at as i64 + crate::model::local_offset()).max(0) as u64;
    let (days, secs) = ((local / 86_400) as i64, local % 86_400);
    // the civil date of a day count (days since 1970-01-01)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year}-{month:02}-{day:02} {:02}:{:02}", secs / 3600, secs % 3600 / 60)
}

/// How long until `at`, in the two largest units that apply.
fn time_left(at: u64, now: u64) -> String {
    let minutes = at.saturating_sub(now).div_ceil(60);
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    match (days, hours, minutes) {
        (0, 0, m) => trf("{} min", &[&m.to_string()]),
        (0, h, 0) => trf("{} hr", &[&h.to_string()]),
        (0, h, m) => trf("{} hr {} min", &[&h.to_string(), &m.to_string()]),
        (d, 0, _) => trf("{} d", &[&d.to_string()]),
        (d, h, _) => trf("{} d {} hr", &[&d.to_string(), &h.to_string()]),
    }
}

pub(super) fn expiry_text(at: u64, now: u64) -> String {
    if at <= now {
        return tr("Expired").into();
    }
    trf("Expires {} ({} left)", &[&local_stamp(at), &time_left(at, now)])
}

impl AgentUsage {
    /// What each free reset is, when it lapses and which limits it restores.
    fn show_grants(&self, ui: &mut egui::Ui, p: &theme::Palette) {
        if self.snapshot.grants.is_empty() {
            return;
        }
        let now = now_secs();
        ui.ctx().request_repaint_after(Duration::from_secs(60));
        for grant in &self.snapshot.grants {
            ui.add_space(8.0);
            egui::Frame::new()
                .fill(p.card)
                .stroke(egui::Stroke::new(1.0, p.bubble))
                .corner_radius(12)
                .inner_margin(Margin::symmetric(14, 11))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let (name, lines) = grant_lines(grant, now);
                    ui.add(egui::Label::new(
                        RichText::new(name).size(13.0).line_height(Some(19.0)).bold().color(p.text),
                    ).wrap());
                    for (text, warn) in lines {
                        ui.add_space(3.0);
                        let color = if warn { p.text } else { p.weak };
                        ui.add(egui::Label::new(
                            RichText::new(text).size(12.5).line_height(Some(18.0)).color(color),
                        ).wrap());
                    }
                });
        }
    }

    pub(super) fn matches_link(&self, link: &ProxyLink) -> bool {
        self.link.as_ref() == Some(link)
    }

    pub(super) fn use_link(&mut self, link: &ProxyLink) {
        if !self.matches_link(link) {
            *self = Self {
                link: Some(link.clone()),
                ..Self::default()
            };
        }
    }

    pub(super) fn windows(&self) -> Option<&[Limit]> {
        (!self.snapshot.windows.is_empty()).then_some(self.snapshot.windows.as_slice())
    }

    pub(super) fn arrived(&mut self, thread: String, started: Instant, snapshot: UsageSnapshot) {
        if self.started.is_some_and(|last| started <= last) || self.busy {
            return;
        }
        if self.thread.as_ref() != Some(&thread) || self.snapshot.offer != snapshot.offer {
            self.confirm = None;
        }
        self.thread = Some(thread);
        self.started = Some(started);
        self.snapshot = snapshot;
    }

    pub(super) fn waiting_for(&self, key: &str) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|attempt| attempt.claim.key == key)
    }

    pub(super) fn redeemed(&mut self, result: Result<ResetResponse, i64>) {
        self.busy = false;
        let retrying = std::mem::take(&mut self.retrying);
        self.started = Some(Instant::now());
        self.message = match result {
            Ok(response) => {
                self.pending = None;
                self.snapshot = response.snapshot;
                response.outcome.map(|outcome| {
                    (
                        match outcome {
                            Outcome::Reset | Outcome::AlreadyRedeemed => "Usage limit reset.",
                            Outcome::NothingToReset => {
                                "No usage limit is eligible for a reset yet."
                            }
                            Outcome::NoCredit => "No free reset is available.",
                            Outcome::Cooldown => "A reset was just used. Try again in a minute.",
                        },
                        false,
                    )
                })
            }
            Err(code) => {
                let message = match code {
                    ACCOUNT_CHANGED if !retrying => {
                        self.pending = None;
                        "The agent account changed. Check reset availability again."
                    }
                    MISSING_CLI => "The Codex CLI is unavailable on the agent host.",
                    SIGN_IN => "Sign in to this agent on the agent host.",
                    _ => "The agent did not confirm the reset. Retry to check the same redemption.",
                };
                self.snapshot.offer = None;
                self.snapshot.resets = None;
                Some((message, true))
            }
        };
    }

    pub(super) fn show_reset(
        &mut self,
        ui: &mut egui::Ui,
        p: &theme::Palette,
        backend: &Backend,
        live: Option<&str>,
    ) {
        let status: String = if self.busy {
            tr("Redeeming reset…").into()
        } else if self.pending.is_some() {
            tr("Redemption status unknown").into()
        } else {
            match self.snapshot.resets {
                Some(0) => tr("No free reset is available.").into(),
                Some(count) => trf("Free resets available: {}", &[&count.to_string()]),
                None => tr("Reset availability unknown").into(),
            }
        };
        ui.label(RichText::new(status).size(13.0).line_height(Some(19.0)).color(p.weak));
        if let Some((message, error)) = self.message {
            ui.add_space(4.0);
            ui.label(RichText::new(tr(message))
                .size(13.0).line_height(Some(19.0)).color(if error { p.bad } else { p.text }));
        }

        self.show_grants(ui, p);

        if let Some(attempt) = self.pending.as_ref() {
            ui.add_space(8.0);
            if dialog_button(
                ui,
                tr("Retry redemption"),
                !self.busy && live == Some(attempt.thread.as_str()),
            )
            .clicked()
            {
                backend.send(Cmd::RedeemUsage {
                    thread: attempt.thread.clone(),
                    claim: attempt.claim.clone(),
                });
                self.busy = true;
                self.retrying = true;
                self.message = None;
            }
            return;
        }
        let Some(thread) = live.filter(|id| Some(*id) == self.thread.as_deref()) else {
            self.confirm = None;
            return;
        };
        let Some(offer) = self.snapshot.offer.as_ref() else {
            return;
        };
        ui.add_space(8.0);
        if dialog_button(ui, tr("Use free reset"), true).clicked() {
            self.confirm = Some(offer.clone());
        }
        let Some(offer) = self.confirm.as_ref() else {
            return;
        };
        let dialog =
            egui::Modal::new(egui::Id::unique("confirm_free_reset")).show(ui.ctx(), |ui| {
                ui.set_width(300.0);
                ui.heading(tr("Use one free reset?"));
                if let Some(ResetCredit {
                    title: Some(title), ..
                }) = offer.credit.as_ref()
                {
                    ui.label(title);
                }
                if let Some(at) = offer.credit.as_ref().and_then(|credit| credit.expires_at) {
                    ui.label(expiry_text(at, now_secs()));
                }
                ui.label(tr(
                    "If eligible, this uses one free reset to restore the covered usage limits.",
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if dialog_button(ui, tr("Cancel"), true).clicked() {
                        ui.close();
                    }
                    primary_button(ui, tr("Use free reset"), true, p)
                })
                .inner
            });
        if dialog.inner {
            let claim = Claim {
                account: offer.account.clone(),
                credit_id: offer.credit.as_ref().map(|credit| credit.id.clone()),
                key: uuid::Uuid::new_v4().to_string(),
            };
            backend.send(Cmd::RedeemUsage {
                thread: thread.into(),
                claim: claim.clone(),
            });
            self.pending = Some(Attempt {
                thread: thread.into(),
                claim,
            });
            self.busy = true;
            self.message = None;
            self.confirm = None;
        } else if dialog.should_close() {
            self.confirm = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_written_on_the_local_clock() {
        let offset = crate::model::local_offset();
        let at = |days: i64, h: i64, m: i64| (days * 86_400 + h * 3600 + m * 60 - offset) as u64;
        assert_eq!(local_stamp(at(20_812, 15, 59)), "2026-12-25 15:59");
        assert_eq!(local_stamp(at(21_243, 0, 5)), "2028-02-29 00:05");
        assert_eq!(local_stamp(at(0, 9, 0)), "1970-01-01 09:00");
    }

    #[test]
    fn time_left_uses_the_two_largest_units() {
        let now = 1_000_000;
        let left = |secs: u64| time_left(now + secs, now);
        assert_eq!(left(45 * 60), trf("{} min", &["45"]));
        assert_eq!(left(2 * 3600), trf("{} hr", &["2"]));
        assert_eq!(left(2 * 3600 + 1800 - 1), trf("{} hr {} min", &["2", "30"]));
        assert_eq!(left(3 * 86_400), trf("{} d", &["3"]));
        assert_eq!(left(3 * 86_400 + 5 * 3600 + 600), trf("{} d {} hr", &["3", "5"]));
        assert_eq!(expiry_text(now, now), tr("Expired"));
    }

    #[test]
    fn a_grant_says_what_it_is_when_it_lapses_and_what_it_restores() {
        let now = 1_000_000;
        let grant = ResetGrant {
            title: Some("One full limit reset".into()),
            left: 2,
            expires_at: Some(now + 7200),
            covers: vec!["five_hour".into(), "Opus · seven_day".into()],
            usable: false,
            needs_limit: true,
        };
        let (name, lines) = grant_lines(&grant, now);
        assert_eq!(name, "One full limit reset × 2");
        assert_eq!(lines.len(), 3);
        assert!(lines[0].0.contains(&time_left(now + 7200, now)) && !lines[0].1);
        assert_eq!(lines[1].0, trf("Restores: {}", &[&format!("{}, Opus · {}", tr("5-hour limit"), tr("Weekly limit"))]));
        assert_eq!(lines[2].0, tr("Usable once you reach a limit"));

        let bare = ResetGrant { left: 1, usable: true, ..Default::default() };
        assert_eq!(grant_lines(&bare, now), (tr("Free reset").to_owned(), Vec::new()));
        let lapsed = ResetGrant { expires_at: Some(now), usable: true, ..Default::default() };
        assert_eq!(grant_lines(&lapsed, now).1, vec![(tr("Expired").to_owned(), true)]);
    }
}
