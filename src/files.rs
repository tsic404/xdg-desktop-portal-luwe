//! FileChooser backend flow: maps standard options to trusted prompt choices
//! and only delivers the confirmed object (C-17, C-36, AC-16).

use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;

use crate::backend::{
    option_bool, validate_consumed_choices, PortalBackend, PromptNavigator, PromptOutcome,
    RequestGate, StandardCall, StandardOutcome, StandardResults,
};
use crate::protocol::{
    validate_basename, validate_label, Id, PortalError, PortalResult, PromptChoice, PromptKind,
    Reason,
};
use crate::world::PromptNavigate;
use crate::world::{FileEntry, FileKind, FileProvider};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileMode {
    Open { multiple: bool, directory: bool },
    SaveFile,
    SaveFiles,
}

#[derive(Debug, Clone)]
struct FilterRule {
    kind: u32,
    pattern: String,
}

#[derive(Debug, Clone)]
struct Filter {
    name: String,
    rules: Vec<FilterRule>,
}

#[derive(Debug, Clone)]
struct FileCandidate {
    path: PathBuf,
    label: String,
    is_directory: bool,
    deliverable: bool,
    writable: bool,
}

struct ModelState {
    current_dir: PathBuf,
    basename: Option<String>,
    filter_index: usize,
    snapshots: HashMap<u64, HashMap<Id, FileCandidate>>,
}

pub struct FileSelectionModel {
    mode: FileMode,
    provider: Arc<dyn FileProvider>,
    filters: Vec<Filter>,
    savefiles: Vec<String>,
    state: Mutex<ModelState>,
}

impl FileSelectionModel {
    fn new(
        mode: FileMode,
        provider: Arc<dyn FileProvider>,
        current_dir: PathBuf,
        basename: Option<String>,
        filters: Vec<Filter>,
        filter_index: usize,
        savefiles: Vec<String>,
    ) -> Self {
        Self {
            mode,
            provider,
            filters,
            savefiles,
            state: Mutex::new(ModelState {
                current_dir,
                basename,
                filter_index,
                snapshots: HashMap::new(),
            }),
        }
    }

    async fn rebuild(&self, revision: u64) -> PortalResult<Vec<PromptChoice>> {
        let (current_dir, basename, filter_index) = {
            let state = self.state.lock().expect("file model lock");
            (
                state.current_dir.clone(),
                state.basename.clone(),
                state.filter_index,
            )
        };
        let entries = self.provider.list(&current_dir).await?;
        let filter = self.filters.get(filter_index);
        let mut candidates: Vec<FileCandidate> = Vec::new();
        let mut entries: Vec<FileEntry> = entries;
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        for (index, entry) in entries.iter().enumerate() {
            let is_directory = entry.kind == FileKind::Directory;
            let label = candidate_label(&entry.name, is_directory, index);
            match self.mode {
                FileMode::Open {
                    directory: true, ..
                } => {
                    if is_directory {
                        candidates.push(FileCandidate {
                            path: entry.path.clone(),
                            label,
                            is_directory,
                            deliverable: true,
                            writable: false,
                        });
                    }
                }
                FileMode::Open {
                    directory: false, ..
                } => {
                    if is_directory {
                        candidates.push(FileCandidate {
                            path: entry.path.clone(),
                            label,
                            is_directory,
                            deliverable: false,
                            writable: false,
                        });
                    } else if filter_matches(&entry.name, filter) {
                        candidates.push(FileCandidate {
                            path: entry.path.clone(),
                            label,
                            is_directory,
                            deliverable: true,
                            writable: false,
                        });
                    }
                }
                FileMode::SaveFile | FileMode::SaveFiles => {
                    if is_directory {
                        candidates.push(FileCandidate {
                            path: entry.path.clone(),
                            label,
                            is_directory,
                            deliverable: false,
                            writable: true,
                        });
                    }
                }
            }
        }
        match self.mode {
            FileMode::SaveFile => {
                if let Some(name) = &basename {
                    validate_basename(name)?;
                    candidates.push(FileCandidate {
                        path: current_dir.join(name),
                        label: name.clone(),
                        is_directory: false,
                        deliverable: true,
                        writable: true,
                    });
                }
            }
            FileMode::SaveFiles => {
                let folder_label = current_dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| !name.is_empty())
                    .map(|name| format!("{name}/"))
                    .unwrap_or_else(|| "/".to_string());
                candidates.push(FileCandidate {
                    path: current_dir.clone(),
                    label: folder_label,
                    is_directory: true,
                    deliverable: true,
                    writable: true,
                });
            }
            _ => {}
        }
        ensure_unique_labels(&mut candidates);
        let mut snapshot = HashMap::new();
        let mut choices = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            let item = Id::new_random();
            choices.push(PromptChoice {
                item: item.clone(),
                label: candidate.label.clone(),
                window: None,
                device: None,
            });
            snapshot.insert(item, candidate);
        }
        crate::protocol::validate_choices(PromptKind::File, &choices)?;
        self.state
            .lock()
            .expect("file model lock")
            .snapshots
            .insert(revision, snapshot);
        Ok(choices)
    }

    fn resolve(&self, revision: u64, items: &[Id]) -> PortalResult<(Vec<String>, bool)> {
        let state = self.state.lock().expect("file model lock");
        let snapshot = state.snapshots.get(&revision).ok_or_else(|| {
            PortalError::with_detail(Reason::StaleRevision, "confirmation used another revision")
        })?;
        if items.is_empty() {
            return Err(PortalError::new(Reason::InvalidArgument));
        }
        if matches!(
            self.mode,
            FileMode::Open {
                multiple: false,
                ..
            } | FileMode::SaveFile
                | FileMode::SaveFiles
        ) && items.len() != 1
        {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "this request accepts exactly one selection",
            ));
        }
        let mut selected = Vec::new();
        for item in items {
            let candidate = snapshot.get(item).ok_or_else(|| {
                PortalError::with_detail(Reason::NotAuthorized, "item was not offered")
            })?;
            if !candidate.deliverable {
                return Err(PortalError::with_detail(
                    Reason::NotAuthorized,
                    "navigation entry is not a deliverable object",
                ));
            }
            selected.push(candidate.clone());
        }
        if items.len() > 1 && !matches!(self.mode, FileMode::Open { multiple: true, .. }) {
            return Err(PortalError::new(Reason::InvalidArgument));
        }
        let mut uris = Vec::new();
        match self.mode {
            FileMode::Open { directory, .. } => {
                let writable = selected.iter().all(|candidate| candidate.writable);
                for candidate in selected {
                    if directory != candidate.is_directory {
                        return Err(PortalError::with_detail(
                            Reason::InvalidArgument,
                            "selection kind does not match the request",
                        ));
                    }
                    uris.push(file_uri(&candidate.path)?);
                }
                Ok((uris, writable))
            }
            FileMode::SaveFile => {
                let candidate = &selected[0];
                if candidate.is_directory {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "SaveFile needs a file name",
                    ));
                }
                Ok((vec![file_uri(&candidate.path)?], candidate.writable))
            }
            FileMode::SaveFiles => {
                let candidate = &selected[0];
                if !candidate.is_directory {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "SaveFiles needs a target folder",
                    ));
                }
                for name in &self.savefiles {
                    validate_basename(name)?;
                    uris.push(file_uri(&candidate.path.join(name))?);
                }
                Ok((uris, candidate.writable))
            }
        }
    }
}

#[async_trait]
impl PromptNavigator for FileSelectionModel {
    async fn on_navigate(
        &self,
        navigation: &PromptNavigate,
        current_revision: u64,
    ) -> PortalResult<Option<Vec<PromptChoice>>> {
        {
            let mut state = self.state.lock().expect("file model lock");
            if let Some(item) = &navigation.item {
                let target = state
                    .snapshots
                    .get(&current_revision)
                    .and_then(|snapshot| snapshot.get(item))
                    .cloned()
                    .ok_or_else(|| {
                        PortalError::with_detail(Reason::NotAvailable, "unknown navigation item")
                    })?;
                if !target.is_directory {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "navigation item is not a directory",
                    ));
                }
                state.current_dir = target.path;
            }
            if let Some(index) = navigation.filter_index {
                if index as usize >= self.filters.len() {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "filter index is outside the standard filter table",
                    ));
                }
                state.filter_index = index as usize;
            }
            if let Some(name) = &navigation.basename {
                if !matches!(self.mode, FileMode::SaveFile) {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "basename is only valid for SaveFile",
                    ));
                }
                validate_basename(name)?;
                state.basename = Some(name.clone());
            }
        }
        let choices = self.rebuild(current_revision + 1).await?;
        Ok(Some(choices))
    }
}

impl PortalBackend {
    pub async fn open_file(&self, call: StandardCall, gate: Arc<RequestGate>) -> StandardOutcome {
        let options = match call.options.as_object() {
            Some(options) => options.clone(),
            None => return StandardOutcome::failed(),
        };
        let multiple = match option_bool(&options, "multiple", false) {
            Ok(value) => value,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let directory = match option_bool(&options, "directory", false) {
            Ok(value) => value,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let filters = match parse_filters(options.get("filters")) {
            Ok(filters) => filters,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let filter_index = parse_current_filter(options.get("current_filter"), &filters);
        let current_dir = match parse_path_option(options.get("current_folder")) {
            Ok(Some(path)) => path,
            Ok(None) => default_directory(),
            Err(error) => return StandardOutcome::failed_from(error),
        };
        self.run_file_chooser(
            call,
            gate,
            FileMode::Open {
                multiple,
                directory,
            },
            current_dir,
            None,
            filters,
            filter_index,
            Vec::new(),
        )
        .await
    }

    pub async fn save_file(&self, call: StandardCall, gate: Arc<RequestGate>) -> StandardOutcome {
        let options = match call.options.as_object() {
            Some(options) => options.clone(),
            None => return StandardOutcome::failed(),
        };
        let filters = match parse_filters(options.get("filters")) {
            Ok(filters) => filters,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let filter_index = parse_current_filter(options.get("current_filter"), &filters);
        let current_dir = match parse_path_option(options.get("current_folder")) {
            Ok(Some(path)) => path,
            Ok(None) => default_directory(),
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let mut basename = options
            .get("current_name")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(name) = &basename {
            if let Err(error) = validate_basename(name) {
                return StandardOutcome::failed_from(error);
            }
        }
        let current_file = match parse_path_option(options.get("current_file")) {
            Ok(current_file) => current_file,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if let Some(current_file) = current_file {
            if let Some(parent) = current_file.parent() {
                if basename.is_none() {
                    basename = current_file
                        .file_name()
                        .and_then(|name| name.to_str())
                        .map(str::to_string);
                }
                if options.get("current_folder").is_none() {
                    // Only use current_file's parent when no explicit folder
                    // was supplied.
                    return self
                        .run_file_chooser(
                            call,
                            gate,
                            FileMode::SaveFile,
                            parent.to_path_buf(),
                            basename,
                            filters,
                            filter_index,
                            Vec::new(),
                        )
                        .await;
                }
            }
        }
        self.run_file_chooser(
            call,
            gate,
            FileMode::SaveFile,
            current_dir,
            basename,
            filters,
            filter_index,
            Vec::new(),
        )
        .await
    }

    pub async fn save_files(&self, call: StandardCall, gate: Arc<RequestGate>) -> StandardOutcome {
        let options = match call.options.as_object() {
            Some(options) => options.clone(),
            None => return StandardOutcome::failed(),
        };
        let current_dir = match parse_path_option(options.get("current_folder")) {
            Ok(Some(path)) => path,
            Ok(None) => default_directory(),
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let names = match parse_name_array(options.get("files")) {
            Ok(names) if !names.is_empty() => names,
            _ => return StandardOutcome::failed(),
        };
        self.run_file_chooser(
            call,
            gate,
            FileMode::SaveFiles,
            current_dir,
            None,
            Vec::new(),
            0,
            names,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_file_chooser(
        &self,
        call: StandardCall,
        gate: Arc<RequestGate>,
        mode: FileMode,
        current_dir: PathBuf,
        basename: Option<String>,
        filters: Vec<Filter>,
        filter_index: usize,
        savefiles: Vec<String>,
    ) -> StandardOutcome {
        let bound = match self.bind_call(&call).await {
            Ok(bound) => bound,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let model = Arc::new(FileSelectionModel::new(
            mode,
            self.world.files.clone(),
            current_dir,
            basename,
            filters,
            filter_index,
            savefiles,
        ));
        let choices = match model.rebuild(1).await {
            Ok(choices) => choices,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let outcome = self
            .run_prompt(
                &gate,
                &bound.origin,
                PromptKind::File,
                choices,
                Some(model.as_ref()),
            )
            .await;
        let (consent, offered, deadline_ns) = match outcome {
            PromptOutcome::Confirmed {
                consent,
                choices,
                deadline_ns,
                ..
            } => (consent, choices, deadline_ns),
            PromptOutcome::Cancelled => return StandardOutcome::cancelled(),
            PromptOutcome::Closed => return StandardOutcome::Closed,
            PromptOutcome::Failed(error) => return StandardOutcome::failed_from(error),
        };
        if gate.is_closed() {
            return StandardOutcome::Closed;
        }
        if deadline_ns <= self.world.now_ns() || consent.expires_at_ns.get() <= self.world.now_ns()
        {
            return StandardOutcome::failed();
        }
        let consumed = match self
            .world
            .authority
            .consume_portal_consent(
                &bound.origin,
                &consent.consent,
                PromptKind::File,
                &consent.revision,
                &consent.items,
            )
            .await
        {
            Ok(consumed) => consumed,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if consumed.expires_at_ns.get() <= self.world.now_ns()
            || validate_consumed_choices(&consumed.choices, &offered, &consent.items).is_err()
        {
            return StandardOutcome::failed();
        }
        let (uris, writable) = match model.resolve(consent.revision.get(), &consent.items) {
            Ok(pair) => pair,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if let Err(error) = self.recheck_origin(&bound).await {
            return StandardOutcome::failed_from(error);
        }
        if let Err(error) = self.recheck_parent(&bound).await {
            return StandardOutcome::failed_from(error);
        }
        if gate.is_closed() {
            return StandardOutcome::Closed;
        }
        let mut results = StandardResults::new().text_array("uris", uris);
        if matches!(mode, FileMode::Open { .. }) {
            results = results.boolean("writable", writable);
        }
        StandardOutcome::ok(results)
    }
}

fn default_directory() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn parse_path_option(value: Option<&Value>) -> PortalResult<Option<PathBuf>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let bytes: Vec<u8> = value
        .as_array()
        .ok_or_else(|| PortalError::with_detail(Reason::InvalidArgument, "path must be ay"))?
        .iter()
        .map(|byte| {
            byte.as_u64()
                .and_then(|number| u8::try_from(number).ok())
                .ok_or_else(|| PortalError::new(Reason::InvalidArgument))
        })
        .collect::<PortalResult<Vec<u8>>>()?;
    let trimmed = match bytes.last() {
        Some(0) => &bytes[..bytes.len() - 1],
        _ => &bytes[..],
    };
    let text =
        std::str::from_utf8(trimmed).map_err(|_| PortalError::new(Reason::InvalidArgument))?;
    if invalid_suggested_path(text) {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "suggested path must be absolute and free of dot segments",
        ));
    }
    Ok(Some(PathBuf::from(text)))
}

fn invalid_suggested_path(text: &str) -> bool {
    text.is_empty()
        || !text.starts_with('/')
        || text.contains('\0')
        || text
            .split('/')
            .any(|segment| segment == "." || segment == "..")
}

fn parse_name_array(value: Option<&Value>) -> PortalResult<Vec<String>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    for entry in value
        .as_array()
        .ok_or_else(|| PortalError::new(Reason::InvalidArgument))?
    {
        let bytes: Vec<u8> = entry
            .as_array()
            .ok_or_else(|| PortalError::new(Reason::InvalidArgument))?
            .iter()
            .map(|byte| {
                byte.as_u64()
                    .and_then(|number| u8::try_from(number).ok())
                    .ok_or_else(|| PortalError::new(Reason::InvalidArgument))
            })
            .collect::<PortalResult<Vec<u8>>>()?;
        let trimmed = match bytes.last() {
            Some(0) => &bytes[..bytes.len() - 1],
            _ => &bytes[..],
        };
        let name =
            std::str::from_utf8(trimmed).map_err(|_| PortalError::new(Reason::InvalidArgument))?;
        validate_basename(name)?;
        names.push(name.to_string());
    }
    Ok(names)
}

fn parse_filters(value: Option<&Value>) -> PortalResult<Vec<Filter>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let list = value.as_array().ok_or_else(|| {
        PortalError::with_detail(Reason::InvalidArgument, "filters must be an array")
    })?;
    let mut filters = Vec::new();
    for item in list {
        let pair = item
            .as_array()
            .filter(|pair| pair.len() == 2)
            .ok_or_else(|| PortalError::new(Reason::InvalidArgument))?;
        let name = pair[0]
            .as_str()
            .ok_or_else(|| PortalError::new(Reason::InvalidArgument))?;
        let rules = pair[1]
            .as_array()
            .ok_or_else(|| PortalError::new(Reason::InvalidArgument))?;
        let mut parsed_rules = Vec::new();
        for rule in rules {
            let fields = rule
                .as_array()
                .filter(|fields| fields.len() == 2)
                .ok_or_else(|| PortalError::new(Reason::InvalidArgument))?;
            let kind = fields[0]
                .as_u64()
                .and_then(|number| u32::try_from(number).ok())
                .and_then(|kind| (kind <= 1).then_some(kind))
                .ok_or_else(|| PortalError::new(Reason::InvalidArgument))?;
            let pattern = fields[1]
                .as_str()
                .ok_or_else(|| PortalError::new(Reason::InvalidArgument))?;
            parsed_rules.push(FilterRule {
                kind,
                pattern: pattern.to_string(),
            });
        }
        filters.push(Filter {
            name: name.to_string(),
            rules: parsed_rules,
        });
    }
    Ok(filters)
}

fn parse_current_filter(value: Option<&Value>, filters: &[Filter]) -> usize {
    let Some(value) = value else {
        return 0;
    };
    let name = value
        .as_array()
        .and_then(|pair| pair.first())
        .and_then(Value::as_str);
    name.and_then(|name| filters.iter().position(|filter| filter.name == name))
        .unwrap_or(0)
}

fn filter_matches(name: &str, filter: Option<&Filter>) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    if filter.rules.is_empty() {
        return true;
    }
    filter.rules.iter().any(|rule| match rule.kind {
        0 => glob_match(&rule.pattern, name),
        1 => mime_match(&rule.pattern, name),
        _ => false,
    })
}

pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let mut dp = vec![vec![false; text.len() + 1]; pattern.len() + 1];
    dp[0][0] = true;
    for pattern_index in 1..=pattern.len() {
        if pattern[pattern_index - 1] == '*' {
            dp[pattern_index][0] = dp[pattern_index - 1][0];
        }
    }
    for pattern_index in 1..=pattern.len() {
        for text_index in 1..=text.len() {
            dp[pattern_index][text_index] = match pattern[pattern_index - 1] {
                '*' => dp[pattern_index - 1][text_index] || dp[pattern_index][text_index - 1],
                '?' => dp[pattern_index - 1][text_index - 1],
                character => {
                    character == text[text_index - 1] && dp[pattern_index - 1][text_index - 1]
                }
            };
        }
    }
    dp[pattern.len()][text.len()]
}

fn mime_match(pattern: &str, name: &str) -> bool {
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match pattern {
        "image/*" => matches!(
            extension.as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg"
        ),
        "text/*" => matches!(
            extension.as_str(),
            "txt" | "md" | "csv" | "json" | "log" | "toml" | "yaml" | "yml"
        ),
        "text/plain" => extension == "txt",
        "image/png" => extension == "png",
        "image/jpeg" => matches!(extension.as_str(), "jpg" | "jpeg"),
        _ => false,
    }
}

fn candidate_label(name: &str, is_directory: bool, index: usize) -> String {
    let mut label = if name.is_empty() || name.chars().any(char::is_control) {
        format!("item {}", index + 1)
    } else {
        name.to_string()
    };
    if is_directory {
        label.push('/');
    }
    label
}

fn ensure_unique_labels(candidates: &mut [FileCandidate]) {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for candidate in candidates.iter_mut() {
        let count = seen.entry(candidate.label.clone()).or_insert(0);
        *count += 1;
        if *count > 1 {
            candidate.label = format!("{} ({})", candidate.label, *count);
        }
    }
}

pub fn file_uri(path: &Path) -> PortalResult<String> {
    if !path.is_absolute() {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "file URI requires an absolute path",
        ));
    }
    let mut uri = String::from("file://");
    for byte in path.as_os_str().as_bytes() {
        let character = *byte as char;
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '.' | '_' | '~' | '/') {
            uri.push(character);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(uri)
}

pub struct OsFileProvider;

#[async_trait]
impl FileProvider for OsFileProvider {
    async fn list(&self, directory: &Path) -> PortalResult<Vec<FileEntry>> {
        let directory = directory.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let mut entries = Vec::new();
            let reader = std::fs::read_dir(&directory).map_err(|_| {
                PortalError::with_detail(Reason::NotAvailable, "directory is not readable")
            })?;
            for entry in reader.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                let Ok(metadata) = std::fs::metadata(&path) else {
                    continue;
                };
                let kind = if metadata.is_dir() {
                    FileKind::Directory
                } else if metadata.is_file() {
                    FileKind::File
                } else {
                    continue;
                };
                if validate_label(name).is_err() && name.chars().any(char::is_control) {
                    continue;
                }
                let name = name.to_string();
                entries.push(FileEntry { path, name, kind });
            }
            Ok(entries)
        })
        .await
        .map_err(|_| PortalError::new(Reason::NotAvailable))?
    }
}

pub fn parse_basename_for_test(name: &str) -> PortalResult<()> {
    validate_basename(name)
}

pub fn os_default_directory() -> PathBuf {
    default_directory()
}
