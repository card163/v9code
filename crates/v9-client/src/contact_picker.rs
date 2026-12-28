//! The state behind the "choose contacts" dialog of the DingTalk monitor: the organisation tree and the roles are read
//! from the DingTalk CLI one branch at a time, in the background, when the user opens them. Reading only.
use crate::cli_store::{load_pickables, parse_pickables, Pickable};
use std::{collections::HashMap, process::Command, sync::mpsc};

/// The root of the organisation tree.
pub const ROOT: i64 = 1;

pub enum Loaded {
    Dept { id: i64, children: Vec<(i64, String)>, members: Vec<Pickable> },
    Roles(Vec<(String, Vec<(i64, String)>)>),
    Role { id: i64, members: Vec<Pickable> },
    Search(Vec<Pickable>),
    Groups(Vec<Pickable>),
    Failed(String),
}

/// One department or role in the tree.
#[derive(Default, Clone)]
pub struct Node {
    pub open: bool,
    pub loading: bool,
    pub loaded: bool,
    pub children: Vec<(i64, String)>,
    pub members: Vec<Pickable>,
}

pub struct ContactPicker {
    executable: String,
    /// Choosing groups instead of people.
    pub groups: bool,
    /// The groups the user joined (read once).
    pub group_items: Vec<Pickable>,
    pub groups_loading: bool,
    /// 0: by organisation, 1: by role.
    pub tab: usize,
    pub search: String,
    pub results: Vec<Pickable>,
    pub searching: bool,
    /// The people ticked so far: (name, other name events may use).
    pub chosen: Vec<(String, String)>,
    pub depts: HashMap<i64, Node>,
    pub roles: Vec<(String, Vec<(i64, String)>)>,
    pub roles_loaded: bool,
    pub role_nodes: HashMap<i64, Node>,
    pub error: String,
    tx: mpsc::Sender<Loaded>,
    rx: mpsc::Receiver<Loaded>,
}

fn run_json(exe: &str, args: &[&str]) -> Result<serde_json::Value, String> {
    let out = Command::new(exe).args(args).args(["-f", "json", "--yes"]).stdin(std::process::Stdio::null()).output().map_err(|e| e.to_string())?;
    serde_json::from_slice(&out.stdout).map_err(|_| {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        if err.is_empty() { "The DingTalk CLI gave no answer. Is it signed in?".to_string() } else { err.chars().take(200).collect() }
    })
}

pub fn parse_depts(v: &serde_json::Value) -> Vec<(i64, String)> {
    let root = if v["data"].is_object() { &v["data"] } else { v };
    root["result"].as_array().map(|a| a.iter().filter_map(|d| Some((d["deptId"].as_i64()?, d["deptName"].as_str()?.to_string()))).collect()).unwrap_or_default()
}

/// People of a department (`deptUserList`) or of a role (`labelUserList`).
pub fn parse_members(v: &serde_json::Value) -> Vec<Pickable> {
    let root = if v["data"].is_object() { &v["data"] } else { v };
    let list = if root["deptUserList"].is_array() { &root["deptUserList"] } else { &root["labelUserList"] };
    let mut out: Vec<Pickable> = list
        .as_array()
        .map(|a| a.iter().filter_map(|o| {
            let name = o["userInfo"]["name"].as_str().filter(|n| !n.is_empty())?.to_string();
            Some(Pickable { id: o["userInfo"]["userId"].as_str().unwrap_or("").to_string(), name, ..Default::default() })
        }).collect())
        .unwrap_or_default();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

pub fn parse_roles(v: &serde_json::Value) -> Vec<(String, Vec<(i64, String)>)> {
    let root = if v["data"].is_object() { &v["data"] } else { v };
    root["result"].as_array().map(|a| a.iter().filter_map(|g| {
        let labels: Vec<(i64, String)> = g["labels"].as_array()?.iter().filter_map(|l| Some((l["labelId"].as_i64()?, l["name"].as_str()?.to_string()))).collect();
        Some((g["groupName"].as_str().unwrap_or("").to_string(), labels))
    }).collect()).unwrap_or_default()
}

impl ContactPicker {
    /// `chosen`: for people (name, other name), for groups (conversation id, name).
    pub fn new(executable: String, groups: bool, chosen: Vec<(String, String)>) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut p = Self { executable, groups, group_items: Vec::new(), groups_loading: false, tab: 0, search: String::new(), results: Vec::new(), searching: false, chosen, depts: HashMap::new(), roles: Vec::new(), roles_loaded: false, role_nodes: HashMap::new(), error: String::new(), tx, rx };
        if groups {
            p.groups_loading = true;
            p.spawn(|exe| match load_pickables(exe, true, "") {
                Ok(v) => Loaded::Groups(v),
                Err(e) => Loaded::Failed(e),
            });
        } else {
            p.open_dept(ROOT);
        }
        p
    }
    fn spawn(&self, work: impl FnOnce(&str) -> Loaded + Send + 'static) {
        let (exe, tx) = (self.executable.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(work(&exe));
        });
    }
    /// Opens a department, reading its sub-departments and people the first time.
    pub fn open_dept(&mut self, id: i64) {
        let node = self.depts.entry(id).or_default();
        node.open = true;
        if node.loaded || node.loading {
            return;
        }
        node.loading = true;
        self.spawn(move |exe| {
            let sid = id.to_string();
            let children = match run_json(exe, &["contact", "dept", "list-children", "--dept", &sid]) {
                Ok(v) => parse_depts(&v),
                Err(e) => return Loaded::Failed(e),
            };
            // the root holds few people of its own; a failure here only leaves the list short
            let members = run_json(exe, &["contact", "dept", "list-members", "--depts", &sid]).map(|v| parse_members(&v)).unwrap_or_default();
            Loaded::Dept { id, children, members }
        });
    }
    pub fn open_roles(&mut self) {
        if self.roles_loaded {
            return;
        }
        self.roles_loaded = true;
        self.spawn(|exe| match run_json(exe, &["contact", "label", "list"]) {
            Ok(v) => Loaded::Roles(parse_roles(&v)),
            Err(e) => Loaded::Failed(e),
        });
    }
    pub fn open_role(&mut self, id: i64) {
        let node = self.role_nodes.entry(id).or_default();
        node.open = true;
        if node.loaded || node.loading {
            return;
        }
        node.loading = true;
        self.spawn(move |exe| match run_json(exe, &["contact", "label", "list-members", "--id", &id.to_string()]) {
            Ok(v) => Loaded::Role { id, members: parse_members(&v) },
            Err(e) => Loaded::Failed(e),
        });
    }
    pub fn run_search(&mut self) {
        let q = self.search.trim().to_string();
        if q.is_empty() {
            self.results.clear();
            return;
        }
        self.searching = true;
        self.spawn(move |exe| match run_json(exe, &["contact", "user", "search", "--query", &q]) {
            Ok(v) => Loaded::Search(parse_pickables(&v, false)),
            Err(e) => Loaded::Failed(e),
        });
    }
    pub fn busy(&self) -> bool {
        self.searching || self.groups_loading || self.depts.values().chain(self.role_nodes.values()).any(|n| n.loading) || (self.roles_loaded && self.roles.is_empty() && self.error.is_empty())
    }
    pub fn poll(&mut self) {
        while let Ok(got) = self.rx.try_recv() {
            match got {
                Loaded::Dept { id, children, members } => {
                    let n = self.depts.entry(id).or_default();
                    (n.children, n.members, n.loaded, n.loading) = (children, members, true, false);
                }
                Loaded::Role { id, members } => {
                    let n = self.role_nodes.entry(id).or_default();
                    (n.members, n.loaded, n.loading) = (members, true, false);
                }
                Loaded::Roles(r) => self.roles = r,
                Loaded::Groups(g) => {
                    self.group_items = g;
                    self.groups_loading = false;
                }
                Loaded::Search(r) => {
                    self.results = r;
                    self.searching = false;
                }
                Loaded::Failed(e) => {
                    self.error = e;
                    self.searching = false;
                    self.groups_loading = false;
                    for n in self.depts.values_mut().chain(self.role_nodes.values_mut()) {
                        n.loading = false;
                    }
                }
            }
        }
    }
    /// People are told apart by name, groups by conversation id.
    fn key<'a>(&self, p: &'a Pickable) -> &'a str {
        if self.groups { &p.id } else { &p.name }
    }
    pub fn is_chosen(&self, p: &Pickable) -> bool {
        let k = self.key(p);
        self.chosen.iter().any(|(n, _)| n == k)
    }
    pub fn toggle(&mut self, p: &Pickable) {
        let k = self.key(p).to_string();
        if let Some(i) = self.chosen.iter().position(|(n, _)| *n == k) {
            self.chosen.remove(i);
        } else if self.groups {
            self.chosen.push((p.id.clone(), p.name.clone()));
        } else {
            self.chosen.push((p.name.clone(), p.alias.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tree_and_roles_are_read_from_cli_output() {
        let depts = json!({"result":[{"deptId":5,"deptName":"运营"},{"deptName":"no id"}],"success":true});
        assert_eq!(parse_depts(&depts), vec![(5, "运营".to_string())]);
        let members = json!({"deptUserList":[{"userInfo":{"name":"b","userId":"2"}},{"userInfo":{"name":"A","userId":"1"}}]});
        assert_eq!(parse_members(&members).iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["A", "b"]);
        let role = json!({"labelUserList":[{"userInfo":{"name":"洪","userId":"9"}}]});
        assert_eq!(parse_members(&role)[0].id, "9");
        let roles = json!({"result":[{"groupName":"Position","labels":[{"labelId":7,"name":"Manager"}]}]});
        assert_eq!(parse_roles(&roles), vec![("Position".to_string(), vec![(7, "Manager".to_string())])]);
    }

    #[test]
    fn ticking_twice_unticks() {
        let mut p = ContactPicker::new("/nonexistent/dws".into(), false, Vec::new());
        let person = Pickable { name: "李森".into(), ..Default::default() };
        p.toggle(&person);
        assert!(p.is_chosen(&person));
        p.toggle(&person);
        assert!(!p.is_chosen(&person));
    }
}
