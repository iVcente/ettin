//! Reading and checking the handoffs that controllers submit.

use crate::config::{Project, Provider};
use crate::model::{
    Access, CheckCommand, Machine, ModelChoice, Run, RunControl, State, Task, TaskSpec, TaskStatus,
    Workspace,
};
use crate::snapshot;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The longest ID, which keeps the folders of an attempt well below the Windows path limit.
pub const MAX_ID_LENGTH: usize = 48;

/// The largest document that is copied into a run.
const MAX_DOCUMENT_BYTES: u64 = 16 * 1024 * 1024;

/// The name of the read-only workspace with the documents of a run.
pub const DOCUMENTS: &str = "documents";

/// Names that Windows doesn't allow for files, whatever their extension.
const RESERVED_NAMES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// A handoff as written by a controller.
///
/// It names workspaces, checks and providers but can't define them. Those come from the project and
/// the installation, which only a person edits.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Handoff {
    /// The ID of the run. Submitting the same handoff again finds the existing run.
    pub id: String,
    /// The project the work belongs to.
    pub project: String,
    /// A short description for people.
    pub title: String,
    /// How many hours after the first start new attempts may still start.
    pub window_hours: Option<u32>,
    /// Documents of the project that every task may read, each as `name` or `name/path/to/file`.
    #[serde(default)]
    pub documents: Vec<String>,
    /// Runs that have to succeed first. Without any, the run may work next to others.
    #[serde(default)]
    pub after: Vec<String>,
    /// The time before which nothing starts, such as `2026-12-24T23:00`. Without an offset it is
    /// the local time of this computer.
    pub start_at: Option<String>,
    /// Whether the run starts without waiting for others that use the same provider or folders.
    #[serde(default)]
    pub parallel: bool,
    /// Workspaces whose state right before the run is saved for reviewers.
    #[serde(default)]
    pub snapshot: Vec<String>,
    /// The tasks in order of priority.
    #[serde(rename = "task")]
    pub tasks: Vec<HandoffTask>,
}

/// One task of a [`Handoff`].
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HandoffTask {
    /// The ID, unique within the handoff.
    pub id: String,
    /// The provider that has to run it.
    pub provider: String,
    /// The instructions for the agent.
    pub brief: String,
    /// Tasks that have to be done first.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Workspaces it may read.
    #[serde(default)]
    pub read: Vec<String>,
    /// Workspaces it may edit.
    #[serde(default)]
    pub write: Vec<String>,
    /// How much of the machine it needs.
    #[serde(default)]
    pub machine: Machine,
    /// Criteria the agent has to report as met.
    #[serde(default)]
    pub criteria: Vec<String>,
    /// Checks of the project that must have passed on the final files.
    #[serde(default)]
    pub checks: Vec<String>,
    /// The task whose work this one reviews, or `run/task` for one of a run in `after`.
    pub reviews: Option<String>,
    /// The model. Without it, the person who approves the run can choose one.
    pub model: Option<String>,
    /// The reasoning effort, like the model.
    pub effort: Option<String>,
}

/// Why a handoff was refused, with every problem that was found.
#[derive(Debug, thiserror::Error)]
#[error("the handoff was refused:\n- {}", .0.join("\n- "))]
pub struct Refused(pub Vec<String>);

/// Reads a handoff from TOML.
///
/// # Errors
///
/// Returns an error if the text isn't valid TOML or has missing or unknown fields.
pub fn parse(text: &str) -> Result<Handoff, Refused> {
    toml::from_str(text).map_err(|error| Refused(vec![error.to_string()]))
}

/// Returns whether IDs may contain `character`.
pub fn is_id_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '-' || character == '_'
}

/// Returns why `id` can't be used, or `None` if it can. IDs become file names.
pub fn id_problem(id: &str) -> Option<String> {
    if id.is_empty() || id.len() > MAX_ID_LENGTH || !id.chars().all(is_id_character) {
        return Some(format!(
            "'{id}' is not a valid ID, use 1 to {MAX_ID_LENGTH} letters, digits, '-' or '_'"
        ));
    }
    if RESERVED_NAMES.contains(&id.to_ascii_lowercase().as_str()) {
        return Some(format!("'{id}' is a name that Windows reserves"));
    }
    None
}

/// The documents of a handoff, read once so that later edits don't change an approved plan.
#[derive(Debug, Clone)]
pub struct Documents {
    /// The folder where the copies belong.
    pub folder: PathBuf,
    /// The contents by their path inside the folder.
    pub files: BTreeMap<PathBuf, Vec<u8>>,
}

/// Reads the documents that `handoff` asks for. The copies belong into `folder`.
///
/// # Errors
///
/// Returns every document that `project` doesn't offer or that can't be read.
pub fn read_documents(
    handoff: &Handoff,
    project: &Project,
    folder: PathBuf,
) -> Result<Documents, Refused> {
    let mut problems = Vec::new();
    let mut files = BTreeMap::new();
    for wanted in &handoff.documents {
        match read_document(wanted, project) {
            Ok((path, content)) => {
                files.insert(path, content);
            }
            Err(problem) => problems.push(format!("document '{wanted}' {problem}")),
        }
    }
    if problems.is_empty() {
        Ok(Documents { folder, files })
    } else {
        Err(Refused(problems))
    }
}

/// Returns the content of the document `wanted` and its path among the copies, or what is wrong.
fn read_document(wanted: &str, project: &Project) -> Result<(PathBuf, Vec<u8>), String> {
    let unreadable = |error: std::io::Error| format!("can't be read: {error}");
    let (name, inner) = wanted.split_once('/').unwrap_or((wanted, ""));
    let source = project
        .documents
        .get(name)
        .ok_or("is not offered by the project")?;
    let source = std::fs::canonicalize(source).map_err(unreadable)?;
    let (file, inner) = if inner.is_empty() {
        let own = source.file_name().map(PathBuf::from).unwrap_or_default();
        (source, own)
    } else {
        let full = std::fs::canonicalize(source.join(inner)).map_err(unreadable)?;
        // The resolved path decides, so neither '..' nor a link leads to another place.
        let own = full
            .strip_prefix(&source)
            .map(Path::to_owned)
            .map_err(|_| "is outside of its folder")?;
        (full, own)
    };
    let meta = std::fs::metadata(&file).map_err(unreadable)?;
    if !meta.is_file() {
        return Err("is not a file".to_owned());
    }
    if meta.len() > MAX_DOCUMENT_BYTES {
        return Err(format!("is larger than {MAX_DOCUMENT_BYTES} bytes"));
    }
    let content = std::fs::read(&file).map_err(unreadable)?;
    Ok((Path::new(name).join(inner), content))
}

/// Checks `handoff` against its `project` and turns it into a run that waits for approval.
///
/// Every name is resolved here, so later edits to the project never change an approved plan.
///
/// # Errors
///
/// Returns every problem found: invalid or repeated IDs, unknown names, dependency cycles and
/// folders that don't exist.
pub fn resolve(
    handoff: Handoff,
    project: &Project,
    providers: &BTreeMap<String, Provider>,
    documents: &Documents,
    submitted_by: &str,
    now: Timestamp,
) -> Result<Run, Refused> {
    let mut problems = Vec::new();
    problems.extend(id_problem(&handoff.id));
    if handoff.tasks.is_empty() {
        problems.push("there are no tasks".to_owned());
    }
    let mut seen = BTreeSet::new();
    for task in &handoff.tasks {
        problems.extend(id_problem(&task.id));
        // Windows would put 'Build' and 'build' into the same folder.
        if !seen.insert(task.id.to_ascii_lowercase()) {
            problems.push(format!("task '{}' appears twice", task.id));
        }
    }
    let known: BTreeSet<&str> = handoff.tasks.iter().map(|task| task.id.as_str()).collect();
    let folders = resolve_folders(project, &mut problems);
    let mut specs = Vec::new();
    for task in &handoff.tasks {
        specs.push(resolve_task(
            task,
            project,
            providers,
            &known,
            &folders,
            &handoff.after,
            &mut problems,
        ));
    }
    let mut snapshot = BTreeMap::new();
    for name in &handoff.snapshot {
        match folders.get(name) {
            Some(path) => {
                let problem = snapshot::problem(path);
                problems.extend(problem.map(|text| format!("the snapshot of '{name}' {text}")));
                snapshot.insert(name.clone(), path.clone());
            }
            None if project.workspaces.contains_key(name) => {}
            None => problems.push(format!("the snapshot names the unknown workspace '{name}'")),
        }
    }
    if !documents.files.is_empty() || !snapshot.is_empty() {
        if project.workspaces.contains_key(DOCUMENTS) {
            problems.push(format!(
                "no workspace of the project can be called '{DOCUMENTS}'"
            ));
        }
        for spec in &mut specs {
            spec.workspaces.push(Workspace {
                name: DOCUMENTS.to_owned(),
                path: documents.folder.clone(),
                access: Access::Read,
                ignore: Vec::new(),
            });
        }
    }
    let start_at = handoff.start_at.as_deref().and_then(|text| {
        let time = read_time(text);
        if time.is_none() {
            problems.push(format!(
                "'{text}' is no time, write it like 2026-12-24T23:00"
            ));
        }
        time
    });
    if let Some(stuck) = find_cycle(&handoff.tasks, &known) {
        problems.push(format!(
            "these tasks wait for each other: {}",
            stuck.join(", ")
        ));
    }
    if !problems.is_empty() {
        return Err(Refused(problems));
    }
    Ok(Run {
        digest: digest(&handoff, &specs, documents),
        id: handoff.id,
        project: handoff.project,
        title: handoff.title,
        submitted_by: submitted_by.to_owned(),
        submitted_at: now,
        approved_at: None,
        automatic: false,
        after: handoff.after,
        start_at,
        parallel: handoff.parallel,
        queued_at: None,
        window_from: None,
        snapshot,
        window_hours: handoff.window_hours,
        control: RunControl::Active,
        tasks: specs
            .into_iter()
            .map(|spec| new_task(spec, providers))
            .collect(),
    })
}

/// Reads a time with an offset, or a local time without one.
fn read_time(text: &str) -> Option<Timestamp> {
    let local = || {
        let time = text.parse().ok()?;
        jiff::tz::TimeZone::system().to_timestamp(time).ok()
    };
    text.parse().ok().or_else(local)
}

/// Returns the existing folders of `project` by name and reports the others.
fn resolve_folders(project: &Project, problems: &mut Vec<String>) -> BTreeMap<String, PathBuf> {
    let mut folders = BTreeMap::new();
    for (name, path) in &project.workspaces {
        match std::fs::canonicalize(path) {
            Ok(full) if path.is_absolute() && full.is_dir() => {
                folders.insert(name.clone(), plain_path(&full));
            }
            _ => problems.push(format!(
                "workspace '{name}' of the project is not an existing absolute folder: {}",
                path.display()
            )),
        }
    }
    folders
}

/// Returns `path` without the `\\?\` prefix that many programs don't understand.
fn plain_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_owned(),
    }
}

/// Replaces the names in `task` with what they stand for and reports unknown ones.
fn resolve_task(
    task: &HandoffTask,
    project: &Project,
    providers: &BTreeMap<String, Provider>,
    known: &BTreeSet<&str>,
    folders: &BTreeMap<String, PathBuf>,
    after: &[String],
    problems: &mut Vec<String>,
) -> TaskSpec {
    let id = &task.id;
    if !providers.contains_key(&task.provider) {
        problems.push(format!(
            "task '{id}' names the unknown provider '{}'",
            task.provider
        ));
    }
    // A review of an earlier run waits for that whole run instead of a task.
    let (earlier, own) = match task.reviews.as_deref().map(|name| name.split_once('/')) {
        Some(Some((run, _))) => (Some(run), None),
        _ => (None, task.reviews.as_ref()),
    };
    if let Some(run) = earlier
        && !after.iter().any(|other| other == run)
    {
        problems.push(format!("review '{id}' needs the run '{run}' in after"));
    }
    for other in task.depends_on.iter().chain(own) {
        if !known.contains(other.as_str()) {
            problems.push(format!("task '{id}' refers to the unknown task '{other}'"));
        }
    }
    if let Some(target) = own
        && !task.depends_on.contains(target)
    {
        problems.push(format!("review '{id}' has to depend on '{target}'"));
    }
    let mut workspaces: Vec<Workspace> = Vec::new();
    let writes = task.write.iter().map(|name| (name, Access::Write));
    for (name, access) in writes.chain(task.read.iter().map(|name| (name, Access::Read))) {
        if workspaces.iter().any(|workspace| workspace.name == *name) {
            problems.push(format!("task '{id}' lists the workspace '{name}' twice"));
        } else if let Some(path) = folders.get(name) {
            workspaces.push(Workspace {
                name: name.clone(),
                path: path.clone(),
                access,
                ignore: project.ignore.clone(),
            });
        } else if !project.workspaces.contains_key(name) {
            problems.push(format!("task '{id}' names the unknown workspace '{name}'"));
        }
    }
    let mut checks: BTreeMap<String, CheckCommand> = BTreeMap::new();
    for name in &task.checks {
        problems.extend(id_problem(name));
        match project.checks.get(name) {
            None => problems.push(format!("task '{id}' names the unknown check '{name}'")),
            Some(check) => {
                let declared = |list: &[String]| list.contains(&check.workspace);
                if !declared(&task.read) && !declared(&task.write) {
                    problems.push(format!(
                        "check '{name}' of task '{id}' needs the workspace '{}'",
                        check.workspace
                    ));
                }
                checks.insert(name.clone(), check.clone());
            }
        }
    }
    let wanted = ModelChoice {
        model: task.model.clone(),
        effort: task.effort.clone(),
    };
    if let Some(problem) = wanted.problem() {
        problems.push(format!("task '{id}': {problem}"));
    }
    TaskSpec {
        id: id.clone(),
        provider: task.provider.clone(),
        brief: task.brief.clone(),
        depends_on: task.depends_on.clone(),
        workspaces,
        machine: task.machine,
        criteria: task.criteria.clone(),
        checks,
        reviews: task.reviews.clone(),
        wanted,
    }
}

/// A handoff that was read and resolved, but not added yet.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The run it becomes.
    pub run: Run,
    /// Its documents.
    pub documents: Documents,
    /// Its text.
    pub text: String,
}

/// Sorts `plans` so that each comes after those that it waits for.
///
/// # Errors
///
/// Returns every run that waits for an unknown one, exists twice or waits for itself in the end.
pub fn order(mut plans: Vec<Plan>, state: &State) -> Result<Vec<Plan>, Refused> {
    let ids: Vec<String> = plans.iter().map(|plan| plan.run.id.clone()).collect();
    let mut problems = Vec::new();
    for (index, plan) in plans.iter().enumerate() {
        let id = &plan.run.id;
        if ids[..index]
            .iter()
            .any(|other| other.eq_ignore_ascii_case(id))
        {
            problems.push(format!("the ID '{id}' is used twice"));
        }
        for name in plan
            .run
            .tasks
            .iter()
            .filter_map(|task| task.spec.reviews.as_ref())
        {
            let Some((run, task)) = name.split_once('/') else {
                continue;
            };
            let mut runs = plans
                .iter()
                .map(|plan| &plan.run)
                .chain(state.runs.get(run));
            if !runs.any(|other| other.id == run && other.task(task).is_some()) {
                problems.push(format!("run '{id}' reviews the unknown task '{name}'"));
            }
        }
        for other in &plan.run.after {
            if !ids.contains(other) && !state.runs.contains_key(other) {
                problems.push(format!("run '{id}' waits for the unknown run '{other}'"));
            }
        }
    }
    if !problems.is_empty() {
        return Err(Refused(problems));
    }
    let mut sorted: Vec<Plan> = Vec::new();
    while !plans.is_empty() {
        let open: Vec<String> = plans.iter().map(|plan| plan.run.id.clone()).collect();
        let ready = |plan: &Plan| !plan.run.after.iter().any(|other| open.contains(other));
        let Some(index) = plans.iter().position(ready) else {
            let stuck = open.join(", ");
            return Err(Refused(vec![format!(
                "these runs wait for each other: {stuck}"
            )]));
        };
        sorted.push(plans.remove(index));
    }
    Ok(sorted)
}

/// Returns the tasks that can never start because they wait for each other, if there are any.
fn find_cycle(tasks: &[HandoffTask], known: &BTreeSet<&str>) -> Option<Vec<String>> {
    let mut finished: BTreeSet<&str> = BTreeSet::new();
    loop {
        let before = finished.len();
        for task in tasks {
            // Unknown tasks are reported on their own and must not look like a cycle.
            let ready =
                |id: &String| finished.contains(id.as_str()) || !known.contains(id.as_str());
            if task.depends_on.iter().all(ready) {
                finished.insert(&task.id);
            }
        }
        if finished.len() == before {
            break;
        }
    }
    let stuck = tasks
        .iter()
        .filter(|task| !finished.contains(task.id.as_str()));
    let stuck: Vec<String> = stuck.map(|task| task.id.clone()).collect();
    (!stuck.is_empty()).then_some(stuck)
}

/// Returns a digest of everything an approval covers.
fn digest(handoff: &Handoff, specs: &[TaskSpec], documents: &Documents) -> String {
    let hashes: BTreeMap<&PathBuf, String> = documents
        .files
        .iter()
        .map(|(path, content)| (path, crate::files::hex(&Sha256::digest(content))))
        .collect();
    let plan = (
        &handoff.id,
        &handoff.project,
        &handoff.title,
        handoff.window_hours,
        specs,
        hashes,
    );
    let mut bytes =
        serde_json::to_vec(&plan).expect("a plan only holds types that JSON can represent");
    // Plans without them keep the digest that they had before these fields existed.
    if !handoff.after.is_empty() || !handoff.snapshot.is_empty() {
        let order = serde_json::to_vec(&(&handoff.after, &handoff.snapshot));
        bytes.extend(order.expect("lists of names can be represented"));
    }
    bytes.extend(handoff.start_at.iter().flat_map(|time| time.bytes()));
    if handoff.parallel {
        bytes.extend(b"parallel");
    }
    crate::files::hex(&Sha256::digest(bytes))
}

/// Returns the progress record of a task that was never tried.
///
/// The defaults in `providers` are copied, so later changes of the settings don't alter a plan.
fn new_task(spec: TaskSpec, providers: &BTreeMap<String, Provider>) -> Task {
    let default = providers.get(&spec.provider);
    let default = default.map_or_else(ModelChoice::default, Provider::default_choice);
    Task {
        choice: spec.wanted.or(&default),
        spec,
        status: TaskStatus::Pending,
        attempts: 0,
        repairs: 0,
        retries: 0,
        transient_failures: 0,
        launch_failures: 0,
        review_cycles: 0,
        not_before: None,
        resume_note: None,
        directions: Vec::new(),
        outcome: "Not started.".to_owned(),
    }
}
