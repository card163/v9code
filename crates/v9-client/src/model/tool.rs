//! Describing tool calls in words: what one does, and a summary of a run of them.

use super::*;

impl ToolItem {
    fn action(&self) -> &str {
        let title = self.title.trim();
        let name = title.rsplit("__").next().unwrap_or(title);
        let action = match name {
            "read_file" | "Read" => "Read files",
            "edit_file" | "write_file" | "Edit" | "Write" => "Edit files",
            "ask_user" => "Ask for a choice",
            "browser" => "Inspect browser",
            "terminal" => "Use terminal",
            "Grep" | "Glob" => "Search code",
            _ => match self.kind.as_str() {
                "read" => "Read files", "search" => "Search code", "fetch" => "Request web content",
                "edit" => "Edit files", "delete" => "Delete files", "move" => "Move files",
                _ => v9_core::acp::command_action(title).unwrap_or(
                    if matches!(name, "run_command" | "Shell" | "Bash" | "Terminal" | "") { "Run shell command" }
                    else { title }
                ),
            },
        };
        action
    }

    pub fn explanation(&self) -> String {
        use crate::i18n::{tr, trf};
        if let Some(purpose) = &self.context.purpose {
            return purpose.clone();
        }
        let action = self.action();
        if let Some(target) = self.context.target.as_deref() {
            let template = match action {
                "Read files" => "Read {} to understand the current implementation",
                "Edit files" => "Edit {} to apply the requested changes",
                "Search code" => "Search {} for matching code",
                "Check code" => "Check {} for errors",
                "Run tests" => "Run tests for {} to check for regressions",
                "Build project" => "Build {} to verify it compiles",
                "Review changes" => "Review changes in {} to verify the edits",
                _ => return format!("{} · {target}", tr(action)),
            };
            return trf(template, &[target]);
        }
        tr(match action {
            "Search code" => "Search code to locate the relevant implementation",
            "Read files" => "Read files to understand the current implementation",
            "Inspect project files" => "Inspect the project layout to locate relevant files",
            "Review changes" => "Review changes to verify what was modified",
            "Check commit history" => "Check commit history to trace earlier changes",
            "Check code" => "Check code for compilation or lint errors",
            "Run tests" => "Run tests to check for regressions",
            "Build project" => "Build the project to verify it compiles",
            "Edit files" => "Edit files to apply the requested changes",
            _ => action,
        }).to_owned()
    }
}

/// Where the run of tools that starts at `start` (a tool) ends, exclusive: the conversation folds it into one
/// group. Thoughts do not split a run, unless one is the last item (the agent is still thinking).
pub fn tool_run_end(items: &[super::Item], start: usize) -> usize {
    let mut n = start;
    while n < items.len() && (matches!(items[n], super::Item::Tool(_)) || (matches!(items[n], super::Item::Thought(_)) && n + 1 < items.len())) {
        n += 1;
    }
    n
}

/// The tools of the last run of `items`, grouped as the conversation does.
pub fn last_tool_run(items: &[super::Item]) -> Vec<&ToolItem> {
    let (mut n, mut last) = (0, (0, 0));
    while n < items.len() {
        if matches!(items[n], super::Item::Tool(_)) {
            let end = tool_run_end(items, n);
            last = (n, end);
            n = end;
        } else {
            n += 1;
        }
    }
    items[last.0..last.1].iter().filter_map(|i| if let super::Item::Tool(t) = i { Some(t) } else { None }).collect()
}

/// The text the conversation shows for a run of tools: the one tool's explanation, or the group's summary.
pub fn run_headline(tools: &[&ToolItem]) -> String {
    match tools {
        [one] => one.explanation(),
        _ => tool_summary(tools),
    }
}

pub fn tool_summary(tools: &[&ToolItem]) -> String {
    let mut labels = Vec::new();
    let mut failed = 0;
    for tool in tools {
        failed += usize::from(tool.status == "failed");
        let label = crate::i18n::tr(tool.action()).lines().next().unwrap_or_default();
        // Keep the latest action visible even during a long sequence of different tools.
        if let Some(i) = labels.iter().position(|s| *s == label) {
            labels.remove(i);
        }
        labels.push(label);
        if labels.len() > 3 { labels.remove(0); }
    }
    let sep = if crate::i18n::current() == crate::i18n::Lang::Zh { "、" } else { ", " };
    let mut text = labels.iter().map(|s| {
        if s.chars().count() > 32 { format!("{}…", s.chars().take(31).collect::<String>()) } else { s.to_string() }
    }).collect::<Vec<_>>().join(sep);
    if let Some(current) = tools.iter().rev().find(|t| matches!(t.status.as_str(), "pending" | "in_progress")).or_else(|| tools.last()) {
        if current.context.purpose.is_some() || current.context.target.is_some() || labels.len() == 1 {
            text = current.explanation();
        }
    }
    if tools.len() > 1 { text.push_str(&crate::i18n::trf(" · {} steps", &[&tools.len().to_string()])); }
    if failed > 0 { text.push_str(&crate::i18n::trf(", {} failed", &[&failed.to_string()])); }
    text
}

/// What the finished turn did, for a turn that worked (ran tools) but ended without a closing word
/// from the agent.
pub(super) fn turn_summary(items: &[Item]) -> Option<String> {
    let from = items.iter().rposition(|i| matches!(i, Item::User(_))).map_or(0, |i| i + 1);
    let turn = &items[from..];
    let last_work = turn.iter().rposition(|i| matches!(i, Item::Tool(_)))?;
    if turn[last_work..].iter().any(|i| matches!(i, Item::Agent(t) if !t.trim().is_empty())) {
        return None;
    }
    let tools: Vec<&ToolItem> = turn.iter().filter_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).collect();
    Some(tool_summary(&tools))
}
