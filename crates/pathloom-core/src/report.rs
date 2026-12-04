//! Progress report in plain words (CLI `report`, MCP `report`, the app's "copy report"): what was done in the last
//! days, risks, what waits for the owner. Text comes in English and Ukrainian.

use crate::agenda::{AgendaItem, date_to_days, days_to_date};
use crate::approvals::Waiting;
use crate::{Project, Result};
use std::collections::{HashMap, HashSet};

/// One task that is done now: latest time wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoneRow {
    pub task_id: String,
    pub title: String,
    pub at: String,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub days: u32,
    pub done: Vec<DoneRow>,
    pub overdue: Vec<AgendaItem>,
    pub blocked: Vec<AgendaItem>,
    pub waiting: Waiting,
}

/// `uk` when the user's language is Ukrainian (`LC_ALL`/`LANG`, on Windows the user locale), else `en`.
pub fn system_lang() -> &'static str {
    let env = std::env::var("LC_ALL").ok().filter(|v| !v.is_empty()).or_else(|| std::env::var("LANG").ok()).unwrap_or_default();
    if env.starts_with("uk") || (env.is_empty() && windows_locale().starts_with("uk")) { "uk" } else { "en" }
}

#[cfg(windows)]
fn windows_locale() -> String {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("reg")
        .args(["query", r"HKCU\Control Panel\International", "/v", "LocaleName"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().last().unwrap_or("").to_string()).unwrap_or_default()
}

#[cfg(not(windows))]
fn windows_locale() -> String {
    String::new()
}

/// `lang` given by the caller, else the system language.
pub fn resolve_lang(lang: Option<&str>) -> &'static str {
    match lang {
        Some(l) if l.starts_with("uk") => "uk",
        Some(l) if l.starts_with("en") => "en",
        _ => system_lang(),
    }
}

impl Project {
    /// Report for the last `days` days (1-366). `today` is the local date `YYYY-MM-DD`.
    pub fn report(&self, days: u32, today: &str) -> Result<Report> {
        let days = days.clamp(1, 366);
        let since_day = date_to_days(today).map_or(0, |d| d - i64::from(days));
        let since = format!("{}T00:00:00Z", days_to_date(since_day));
        let d = self.digest(&since, today)?;
        let stages = self.load_stages()?;
        let tasks = stages.iter().flat_map(|s| s.tasks.iter().flat_map(|t| std::iter::once(t).chain(t.sub.iter())));
        let titles: HashMap<&str, &str> = tasks.clone().map(|t| (t.id.as_str(), t.title.as_str())).collect();
        let done_now: HashSet<&str> = tasks.filter(|t| t.is_done()).map(|t| t.id.as_str()).collect();
        let mut done: Vec<DoneRow> = Vec::new();
        let mut row_of: HashMap<&str, usize> = HashMap::new();
        for e in &d.done {
            if e.tasks.is_empty() {
                done.push(DoneRow { task_id: String::new(), title: e.summary.clone(), at: e.at.clone() });
            }
            for t in e.tasks.iter().filter(|t| done_now.contains(t.as_str())) {
                let row = DoneRow { task_id: t.clone(), title: titles.get(t.as_str()).copied().unwrap_or(&e.summary).to_string(), at: e.at.clone() };
                match row_of.get(t.as_str()) {
                    Some(&i) if done[i].at >= e.at => {}
                    Some(&i) => done[i] = row,
                    None => {
                        row_of.insert(t.as_str(), done.len());
                        done.push(row);
                    }
                }
            }
        }
        Ok(Report { days, done, overdue: d.stuck.overdue, blocked: d.stuck.blocked, waiting: self.waiting()? })
    }
}

impl Report {
    /// One line: "This week: done 12, risks 2, waiting for you 3."
    pub fn text(&self, lang: &str) -> String {
        let risks = self.overdue.len() + self.blocked.len();
        let (done, waiting) = (self.done.len(), self.waiting.total);
        if lang == "uk" {
            let label = match self.days {
                1 => "Сьогодні".to_string(),
                7 => "Цього тижня".to_string(),
                n => format!("Останні {n} дн."),
            };
            format!("{label}: зроблено {done}, ризиків {risks}, чекає на тебе {waiting}.")
        } else {
            let label = match self.days {
                1 => "Today".to_string(),
                7 => "This week".to_string(),
                n => format!("Last {n} days"),
            };
            format!("{label}: done {done}, risks {risks}, waiting for you {waiting}.")
        }
    }

    /// Markdown: summary line, done tasks, overdue, blocked.
    pub fn to_markdown(&self, lang: &str) -> String {
        let uk = lang == "uk";
        let mut out = format!("{}\n", self.text(lang));
        let mut sec = |head: &str, rows: Vec<String>| {
            if !rows.is_empty() {
                out.push_str(&format!("\n### {head}\n"));
                rows.iter().for_each(|r| out.push_str(&format!("- {r}\n")));
            }
        };
        sec(if uk { "Зроблено" } else { "Done" }, self.done.iter().map(|r| format!("{} {}", r.task_id, r.title).trim().to_string()).collect());
        let item = |i: &AgendaItem| format!("{} {}", i.key, i.title);
        sec(if uk { "Прострочено" } else { "Overdue" }, self.overdue.iter().map(item).collect());
        sec(if uk { "Заблоковано" } else { "Blocked" }, self.blocked.iter().map(item).collect());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_in_both_languages() {
        let r = Report { days: 7, done: vec![], overdue: vec![], blocked: vec![], waiting: Waiting { total: 3, approvals: 0, decisions: 0, proposals: 0, owner_tasks: 0 } };
        assert_eq!(r.text("en"), "This week: done 0, risks 0, waiting for you 3.");
        assert!(r.text("uk").starts_with("Цього тижня: зроблено 0"));
        assert_eq!(resolve_lang(Some("uk-UA")), "uk");
    }
}
