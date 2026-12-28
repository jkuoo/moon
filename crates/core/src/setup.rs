//! First-run setup: whether the local server can be started as configured, which
//! server programs and model files are on this PC, and saving a choice of files
//! together with launch settings that suit the chosen model.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::Serialize;

use crate::config::Config;
use crate::gguf::{self, Header};

pub const SERVER_NAME: &str = "llama-server.exe";

/// How long a search for files may take, and how many folder entries it may look at.
pub const SEARCH_TIME: Duration = Duration::from_secs(4);
const MOST_ENTRIES: usize = 60_000;
const MOST_LISTED: usize = 100;

/// The context window when the model allows it. Smaller files get less: they are
/// usually run on smaller graphics cards, where a long context does not fit beside them.
const CONTEXT_CAP: u64 = 65536;
const MOST_OUTPUT: u64 = 16384;

#[derive(Debug, Clone, Serialize)]
pub struct FileState {
    pub path: String,
    pub found: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Files {
    pub server: FileState,
    pub model: FileState,
    /// Optional: an empty path means images are left out.
    pub mmproj: FileState,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    /// The model server is on this PC and its program, its model file or the image
    /// file it is set to load is missing: it cannot start as configured.
    pub needed: bool,
    pub local: bool,
    pub message: String,
    pub files: Files,
}

fn file_state(path: &str) -> FileState {
    FileState { path: path.to_owned(), found: !path.trim().is_empty() && Path::new(path).is_file() }
}

pub fn check(cfg: &Config) -> Check {
    let files = Files {
        server: file_state(&cfg.server.exe),
        model: file_state(&cfg.server.model_path),
        mmproj: file_state(&cfg.server.mmproj_path),
    };
    let local = cfg.provider.is_local();
    let image_missing = !files.mmproj.path.trim().is_empty() && !files.mmproj.found;
    let needed = local && !(files.server.found && files.model.found && !image_missing);
    let message = if !local {
        format!("The model is reached at {}, so nothing needs setting up on this PC.", cfg.provider.base_url)
    } else if !files.server.found && !files.model.found {
        "Choose the llama.cpp server program and a model file to get started.".to_owned()
    } else if !files.server.found {
        format!("The llama.cpp server program was not found at {}.", show(&files.server.path))
    } else if !files.model.found {
        format!("The model file was not found at {}.", show(&files.model.path))
    } else if image_missing {
        format!("The image file was not found at {}. Choose it again, or leave it empty.", files.mmproj.path)
    } else {
        "Ready: the server program and the model were found.".to_owned()
    };
    Check { needed, local, message, files }
}

fn show(path: &str) -> &str {
    if path.trim().is_empty() { "(none chosen)" } else { path }
}

// ---------------------------------------------------------------------------------
// Looking for files

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ServerFound {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ModelFound {
    /// The file to choose: part 1 of a split model.
    pub path: String,
    /// The file name without the `.gguf` and the part numbers.
    pub name: String,
    /// All parts together.
    pub size_mb: u64,
    pub parts: u32,
    pub parts_found: u32,
    pub complete: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ImageFound {
    pub path: String,
    pub name: String,
    pub size_mb: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Found {
    pub servers: Vec<ServerFound>,
    pub models: Vec<ModelFound>,
    pub mmproj: Vec<ImageFound>,
    /// False when the search stopped early (time or size limit); some files may be missing.
    pub complete: bool,
    pub searched_ms: u64,
}

/// A folder to look in and how many levels of folders below it.
#[derive(Debug, Clone)]
pub struct Place {
    pub dir: PathBuf,
    pub depth: u32,
}

impl Place {
    fn new(dir: impl Into<PathBuf>, depth: u32) -> Self {
        Self { dir: dir.into(), depth }
    }
}

/// The folders where llama.cpp and models usually end up. `RUSTHARNESS_SEARCH`
/// (folders separated by `;`) replaces them; the folders on PATH are always looked at.
pub fn usual_places() -> Vec<Place> {
    if let Some(list) = std::env::var_os("RUSTHARNESS_SEARCH").filter(|v| !v.is_empty()) {
        return std::env::split_paths(&list).map(|d| Place::new(d, 4)).collect();
    }
    let mut places = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        places.push(Place::new(PathBuf::from(local).join("Moon-Qwen"), 3));
    }
    places.extend(crate::profiles::directories().into_iter().map(|dir| Place::new(dir, 4)));
    for drive in fixed_drives() {
        if let Ok(entries) = std::fs::read_dir(&drive) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if name.starts_with("llama") && entry.file_type().is_ok_and(|t| t.is_dir()) {
                    places.push(Place::new(entry.path(), 3));
                }
            }
        }
        places.push(Place::new(drive.join("models"), 4));
    }
    let env = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(home) = env("USERPROFILE") {
        places.push(Place::new(home.join("Downloads"), 3));
        places.push(Place::new(home.join("Desktop"), 2));
        places.push(Place::new(home.join("Documents"), 2));
        places.push(Place::new(home.join("models"), 4));
        places.push(Place::new(home.join(".lmstudio").join("models"), 4));
        places.push(Place::new(home.join(".cache").join("lm-studio").join("models"), 4));
        places.push(Place::new(home.join(".cache").join("llama.cpp"), 2));
        places.push(Place::new(home.join("jan").join("models"), 4));
    }
    if let Some(local) = env("LOCALAPPDATA") {
        places.push(Place::new(local.join("llama.cpp"), 2));
        places.push(Place::new(local.join("nomic.ai").join("GPT4All"), 1));
        // llama.cpp installed with winget.
        if let Ok(entries) = std::fs::read_dir(local.join("Microsoft").join("WinGet").join("Packages")) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().to_lowercase().starts_with("ggml.llamacpp") {
                    places.push(Place::new(entry.path(), 3));
                }
            }
        }
    }
    if let Some(roaming) = env("APPDATA") {
        places.push(Place::new(roaming.join("Jan").join("data").join("models"), 4));
    }
    // A copy of llama.cpp shipped beside this program.
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        places.push(Place::new(dir, 2));
    }
    places
}

/// The folders on PATH, where an installed llama-server.exe may be.
pub fn path_dirs() -> Vec<PathBuf> {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default()
}

fn fixed_drives() -> Vec<PathBuf> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLogicalDrives() -> u32;
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: takes nothing and returns a bit mask.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let root = format!("{}:\\", char::from(b'A' + i));
            let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
            // Only fixed drives: a network or removable drive could keep the search waiting.
            (unsafe { GetDriveTypeW(wide.as_ptr()) } == DRIVE_FIXED).then(|| PathBuf::from(root))
        })
        .collect()
}

/// Folders never worth looking inside.
fn skipped(name: &str) -> bool {
    name.starts_with('.') && name != ".cache"
        || name.starts_with('$')
        || matches!(name, "node_modules" | "windows" | "program files" | "program files (x86)" | "appdata")
}

/// True for a junction or symbolic link: following one could lead in a circle.
fn is_link(entry: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    entry.file_type().is_ok_and(|t| t.is_symlink())
        || entry.metadata().is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

/// Looks through `places` (never following links, within `limit`) and the folders on
/// PATH for llama-server.exe and `.gguf` files.
pub fn search(places: &[Place], path: &[PathBuf], limit: Duration) -> Found {
    let began = Instant::now();
    let deadline = began + limit;
    let mut servers: Vec<ServerFound> = Vec::new();
    let mut ggufs: Vec<(PathBuf, u64)> = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let mut entries = 0usize;
    let mut complete = true;
    let key = |p: &Path| p.to_string_lossy().to_lowercase().trim_end_matches(['\\', '/']).to_owned();

    for dir in path {
        let exe = dir.join(SERVER_NAME);
        if exe.is_file() && seen_files.insert(key(&exe)) {
            servers.push(ServerFound { path: exe.to_string_lossy().into_owned() });
        }
    }

    let mut queue: VecDeque<(PathBuf, u32)> = places.iter().map(|p| (p.dir.clone(), p.depth)).collect();
    'walk: while let Some((dir, depth)) = queue.pop_front() {
        if !seen_dirs.insert(key(&dir)) {
            continue;
        }
        let Ok(list) = std::fs::read_dir(&dir) else { continue };
        for entry in list.flatten() {
            entries += 1;
            if entries > MOST_ENTRIES || Instant::now() > deadline {
                complete = false;
                break 'walk;
            }
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if kind.is_dir() {
                if depth > 0 && !skipped(&name) && !is_link(&entry) {
                    queue.push_back((entry.path(), depth - 1));
                }
            } else if kind.is_file() {
                let file = entry.path();
                if name == SERVER_NAME {
                    if seen_files.insert(key(&file)) {
                        servers.push(ServerFound { path: file.to_string_lossy().into_owned() });
                    }
                } else if name.ends_with(".gguf") && seen_files.insert(key(&file)) {
                    ggufs.push((file, entry.metadata().map(|m| m.len()).unwrap_or(0)));
                }
            }
        }
    }
    let (mut models, mut mmproj) = group_models(ggufs);
    servers.truncate(MOST_LISTED);
    models.truncate(MOST_LISTED);
    mmproj.truncate(MOST_LISTED);
    Found { servers, models, mmproj, complete, searched_ms: began.elapsed().as_millis() as u64 }
}

const MB: u64 = 1024 * 1024;

/// Sorts `.gguf` files into models (the parts of a split model as one) and image files.
pub fn group_models(files: Vec<(PathBuf, u64)>) -> (Vec<ModelFound>, Vec<ImageFound>) {
    struct Group {
        dir: PathBuf,
        prefix: String,
        total: u32,
        parts: BTreeMap<u32, (PathBuf, u64)>,
    }
    let mut images = Vec::new();
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let mut models = Vec::new();
    for (file, size) in files {
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.to_lowercase().contains("mmproj") {
            images.push(ImageFound {
                name: stem(&name).to_owned(),
                path: file.to_string_lossy().into_owned(),
                size_mb: size / MB,
            });
            continue;
        }
        match split_part(&name) {
            Some((prefix, part, total)) => {
                let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
                let key = format!("{}|{}|{total}", dir.to_string_lossy().to_lowercase(), prefix.to_lowercase());
                let group = groups.entry(key).or_insert_with(|| Group { dir, prefix, total, parts: BTreeMap::new() });
                group.parts.insert(part, (file, size));
            }
            None => models.push(ModelFound {
                name: stem(&name).to_owned(),
                path: file.to_string_lossy().into_owned(),
                size_mb: size / MB,
                parts: 1,
                parts_found: 1,
                complete: true,
            }),
        }
    }
    for group in groups.into_values() {
        let first = match group.parts.get(&1) {
            Some((path, _)) => path.clone(),
            None => group.dir.join(part_name(&group.prefix, 1, group.total)),
        };
        let found = group.parts.len() as u32;
        models.push(ModelFound {
            name: group.prefix.clone(),
            path: first.to_string_lossy().into_owned(),
            size_mb: group.parts.values().map(|(_, s)| s).sum::<u64>() / MB,
            parts: group.total,
            parts_found: found,
            complete: found == group.total,
        });
    }
    let by_path = |a: &String, b: &String| a.to_lowercase().cmp(&b.to_lowercase());
    models.sort_by(|a, b| by_path(&a.path, &b.path));
    images.sort_by(|a, b| by_path(&a.path, &b.path));
    (models, images)
}

fn stem(name: &str) -> &str {
    if name.len() > 5 && name[name.len() - 5..].eq_ignore_ascii_case(".gguf") {
        &name[..name.len() - 5]
    } else {
        name
    }
}

/// `Model-00002-of-00003.gguf` → `("Model", 2, 3)`.
pub fn split_part(file_name: &str) -> Option<(String, u32, u32)> {
    let name = stem(file_name);
    if name.len() == file_name.len() {
        return None;
    }
    let (rest, total) = name.rsplit_once("-of-")?;
    let (prefix, part) = rest.rsplit_once('-')?;
    let digits = |s: &str| s.len() == 5 && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(part) || !digits(total) || prefix.is_empty() {
        return None;
    }
    let (part, total): (u32, u32) = (part.parse().ok()?, total.parse().ok()?);
    (part >= 1 && part <= total).then(|| (prefix.to_owned(), part, total))
}

pub fn part_name(prefix: &str, part: u32, total: u32) -> String {
    format!("{prefix}-{part:05}-of-{total:05}.gguf")
}

// ---------------------------------------------------------------------------------
// Saving a choice

#[derive(Debug, Clone)]
pub struct Choice {
    pub server: PathBuf,
    pub model: PathBuf,
    pub mmproj: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Applied {
    pub message: String,
    pub server: String,
    /// Part 1, when the model is split.
    pub model: String,
    pub mmproj: String,
    pub model_name: String,
    pub architecture: Option<String>,
    /// The context the model was trained for, from its file.
    pub trained_context: Option<u64>,
    pub context_window: u64,
    pub max_output_tokens: u64,
    pub reasoning_levels: Vec<String>,
    pub minimal_effort: String,
    pub extra_args: Vec<String>,
    /// Whether `--spec-type draft-mtp` is passed.
    pub draft_mtp: bool,
    pub notes: Vec<String>,
    /// The settings to write, as `config set` takes them.
    #[serde(skip)]
    pub changes: Vec<(String, String)>,
}

/// Checks the chosen files and writes them, with settings to suit the model, to the
/// config file in one step. Nothing is written if a file is refused.
pub fn apply(choice: &Choice) -> Result<Applied> {
    let cfg = Config::load()?;
    let applied = plan(&cfg, choice)?;
    Config::set_many_in_file(&applied.changes)?;
    Ok(applied)
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn same_file(a: &Path, b: &str) -> bool {
    !b.trim().is_empty() && display(&absolute(a)).eq_ignore_ascii_case(&display(&absolute(Path::new(b.trim()))))
}

pub fn check_server(path: &Path, notes: &mut Vec<String>) -> Result<PathBuf> {
    let mut path = absolute(path);
    if path.is_dir() {
        let inside = path.join(SERVER_NAME);
        if !inside.is_file() {
            bail!("{} is a folder with no {SERVER_NAME} in it. Choose llama-server.exe in the llama.cpp folder.", path.display());
        }
        path = inside;
    }
    if !path.is_file() {
        bail!("The server program was not found at {}.", path.display());
    }
    let is_exe = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    let mut start = [0u8; 2];
    let readable = std::fs::File::open(&path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut start));
    if !is_exe || readable.is_err() || &start != b"MZ" {
        bail!("{} is not a Windows program. Choose llama-server.exe in the llama.cpp folder.", path.display());
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name != SERVER_NAME {
        notes.push(format!("The program chosen is {name}, not {SERVER_NAME}; it may not be the llama.cpp server."));
    }
    Ok(path)
}

pub struct ModelFile {
    /// Part 1 of a split model.
    pub path: PathBuf,
    pub header: Header,
    pub size: u64,
    pub parts: u32,
}

pub fn check_model(path: &Path) -> Result<ModelFile> {
    let path = absolute(path);
    if path.is_dir() {
        bail!("{} is a folder. Choose the model's .gguf file inside it.", path.display());
    }
    if !path.is_file() {
        bail!("The model file was not found at {}.", path.display());
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if stem(&name).len() == name.len() {
        bail!("{} is not a GGUF model file (its name should end in .gguf).", path.display());
    }
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let split = split_part(&name);
    let (first, parts) = match &split {
        Some((prefix, _, total)) => {
            let (prefix, total) = (prefix.as_str(), *total);
            let missing: Vec<String> = (1..=total)
                .map(|n| part_name(prefix, n, total))
                .filter(|part| !dir.join(part).is_file())
                .collect();
            if !missing.is_empty() {
                let shown: Vec<&str> = missing.iter().take(3).map(String::as_str).collect();
                bail!(
                    "This model is split into {total} files and {} of them {} missing from {}: {}{}. Download every part into the same folder.",
                    missing.len(),
                    if missing.len() == 1 { "is" } else { "are" },
                    dir.display(),
                    shown.join(", "),
                    if missing.len() > 3 { ", …" } else { "" }
                );
            }
            (dir.join(part_name(prefix, 1, total)), total)
        }
        None => (path.clone(), 1),
    };
    if !gguf::has_magic(&first) {
        bail!(
            "{} is not a GGUF file, though its name ends in .gguf. It may be damaged or still downloading.",
            first.display()
        );
    }
    let header = gguf::read_header(&first)?;
    if header.is_image_part() {
        bail!(
            "{} is an image file (mmproj), not a model. Choose it as the image file, and the model itself as the model.",
            first.display()
        );
    }
    if header.text("general.type") == Some("adapter") {
        bail!("{} is an adapter (LoRA), not a model.", first.display());
    }
    let declared = header.number("split.count").unwrap_or(1).max(1);
    if declared != i64::from(parts) {
        bail!(
            "{} says the model is in {declared} files, but its name says {parts}. Choose part 1 of a complete download.",
            first.display()
        );
    }
    let size = (1..=parts)
        .map(|n| match &split {
            Some((prefix, _, _)) => dir.join(part_name(prefix, n, parts)),
            None => first.clone(),
        })
        .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        .sum();
    Ok(ModelFile { path: first, header, size, parts })
}

pub fn check_mmproj(path: &Path) -> Result<(PathBuf, Header)> {
    let path = absolute(path);
    if !path.is_file() {
        bail!("The image file was not found at {}.", path.display());
    }
    if !gguf::has_magic(&path) {
        bail!("{} is not a GGUF file. The image file is a .gguf whose name usually has \"mmproj\" in it.", path.display());
    }
    let header = gguf::read_header(&path)?;
    if !header.is_image_part() {
        bail!(
            "{} is not an image file (mmproj). Leave the image file empty, or choose the mmproj .gguf made for this model.",
            path.display()
        );
    }
    Ok((path, header))
}

/// Whether an image file was made for this model: its projector hands the model
/// pictures as vectors of `clip.vision.projection_dim` numbers, which must be the
/// model's own width (`<arch>.embedding_length`). `Err` only when both are written
/// in the files and differ; when either is missing the files cannot tell.
pub fn image_fits(model: &Header, image: &Header) -> std::result::Result<(), (i64, i64)> {
    let width = model.arch_number("embedding_length").filter(|n| *n > 0);
    let given = image.number("clip.vision.projection_dim").filter(|n| *n > 0);
    match (width, given) {
        (Some(w), Some(g)) if w != g => Err((g, w)),
        _ => Ok(()),
    }
}

/// What the config should hold for these files. `cfg` is the config as it is now.
pub fn plan(cfg: &Config, choice: &Choice) -> Result<Applied> {
    let mut notes = Vec::new();
    let server = check_server(&choice.server, &mut notes)?;
    let model = check_model(&choice.model)?;
    let mmproj = match &choice.mmproj {
        Some(p) if !p.as_os_str().is_empty() => Some(check_mmproj(p)?),
        _ => None,
    };
    if mmproj.as_ref().is_some_and(|(m, _)| same_file(m, &display(&model.path))) {
        bail!("The image file and the model are the same file.");
    }
    if let Some((path, image)) = &mmproj {
        if let Err((given, width)) = image_fits(&model.header, image) {
            bail!(
                "{} was made for a different model (it gives pictures to a model {given} wide; this one is {width} wide). Choose the image file made for this model, or none.",
                path.display()
            );
        }
    }
    let mmproj = mmproj.map(|(path, _)| path);
    let h = &model.header;
    let architecture = h.architecture().map(str::to_owned);
    let trained = h.arch_number("context_length").and_then(|n| u64::try_from(n).ok()).filter(|n| *n > 0);
    let draft_mtp = h.arch_number("nextn_predict_layers").is_some_and(|n| n > 0);
    let template = h.text("tokenizer.chat_template");
    let (levels, lowest) = reasoning_levels(template);

    // The same model as before keeps its name, sizes, launch options and levels exactly
    // as they are: they may have been tuned by hand.
    let same = same_file(&model.path, &cfg.server.model_path);
    let (model_name, context_window, max_output_tokens) = if same {
        let name = [&cfg.server.alias, &cfg.provider.model]
            .into_iter()
            .find(|name| !name.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| model_name(h.text("general.name"), &model.path));
        (name, cfg.provider.context_window, cfg.provider.max_output_tokens)
    } else {
        let name = model_name(h.text("general.name"), &model.path);
        let window = context_for(model.size, trained);
        (name, window, (window / 4).min(MOST_OUTPUT))
    };
    if !same {
        if let Some(t) = trained.filter(|t| *t < CONTEXT_CAP) {
            notes.push(format!("The model was made for at most {t} tokens of context."));
        }
    }
    if template.is_none() {
        notes.push("The model file has no chat template, so llama.cpp uses a general one. Tool use may not work well.".into());
    }
    if levels.is_empty() && !same {
        notes.push("The model's chat template has no reasoning levels, so none are offered.".into());
    }
    let (levels, minimal_effort, extra_args) = if same {
        (cfg.provider.reasoning_levels.clone(), cfg.provider.minimal_effort.clone(), cfg.server.extra_args.clone())
    } else {
        (levels, lowest.unwrap_or_else(|| cfg.provider.minimal_effort.clone()), launch_args_for(draft_mtp))
    };
    let draft_mtp = extra_args.iter().any(|a| a == "draft-mtp");

    let list = |items: &[String]| serde_json::to_string(items).unwrap_or_else(|_| "[]".into());
    let mmproj_text = mmproj.as_deref().map(display).unwrap_or_default();
    let changes: Vec<(String, String)> = [
        ("server.engine", "llama.cpp".to_string()),
        ("server.exe", display(&server)),
        ("server.model_path", display(&model.path)),
        ("server.mmproj_path", mmproj_text.clone()),
        ("server.alias", model_name.clone()),
        ("server.extra_args", list(&extra_args)),
        ("provider.model", model_name.clone()),
        ("provider.context_window", context_window.to_string()),
        ("provider.max_output_tokens", max_output_tokens.to_string()),
        ("provider.reasoning_levels", list(&levels)),
        ("provider.minimal_effort", minimal_effort.clone()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    Ok(Applied {
        message: format!("Saved. Start the server to load {model_name}."),
        server: display(&server),
        model: display(&model.path),
        mmproj: mmproj_text,
        model_name,
        architecture,
        trained_context: trained,
        context_window,
        max_output_tokens,
        reasoning_levels: levels,
        minimal_effort,
        extra_args,
        draft_mtp,
        notes,
        changes,
    })
}

/// A short name for the model, as the server will serve it: from `general.name`, or
/// else from the file name.
pub fn model_name(general_name: Option<&str>, path: &Path) -> String {
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let from_file = match split_part(&file) {
        Some((prefix, _, _)) => prefix,
        None => stem(&file).to_owned(),
    };
    let source = general_name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&from_file);
    let mut name = String::new();
    for c in source.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
            name.push(c);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let name: String = name.trim_matches(['-', '.']).chars().take(64).collect();
    let name = name.trim_end_matches(['-', '.']).to_owned();
    if name.is_empty() { "local-model".into() } else { name }
}

pub fn context_for(size_bytes: u64, trained: Option<u64>) -> u64 {
    const GIB: u64 = 1 << 30;
    let cap = if size_bytes < 2 * GIB {
        16384
    } else if size_bytes < 6 * GIB {
        32768
    } else {
        CONTEXT_CAP
    };
    trained.map_or(cap, |t| cap.min(t))
}

/// The reasoning levels a chat template accepts, lowest first, and what to send for
/// the lowest ("minimal") when the template has an off switch.
///
/// Only the quoted words inside the template's own statements that mention
/// `reasoning_effort` count, such as `reasoning_effort not in ('xhigh', 'high', 'low',
/// 'off')`. A template that never mentions it gets no levels, and then none is sent:
/// sending one to a model whose template checks it would make every request fail.
pub fn reasoning_levels(template: Option<&str>) -> (Vec<String>, Option<String>) {
    let Some(template) = template.filter(|t| t.contains("reasoning_effort")) else {
        return (Vec::new(), None);
    };
    let mut words: HashSet<String> = HashSet::new();
    let mut rest = template;
    while let Some(open) = rest.find(['{']) {
        let after = &rest[open + 1..];
        let close = match after.chars().next() {
            Some('%') => "%}",
            Some('{') => "}}",
            _ => {
                rest = after;
                continue;
            }
        };
        let Some(end) = after.find(close) else { break };
        let statement = &after[1..end];
        if statement.contains("reasoning_effort") {
            words.extend(quoted(statement));
        }
        rest = &after[end + close.len()..];
    }
    let lowest = ["off", "none", "minimal"].into_iter().find(|w| words.contains(*w)).map(str::to_owned);
    let mut levels: Vec<String> = Vec::new();
    if lowest.is_some() {
        levels.push("minimal".into());
    }
    for level in ["low", "medium", "high", "xhigh", "max"] {
        if words.contains(level) {
            levels.push(level.into());
        }
    }
    (levels, lowest)
}

fn quoted(statement: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut chars = statement.char_indices();
    while let Some((start, c)) = chars.next() {
        if c != '\'' && c != '"' {
            continue;
        }
        let mut end = None;
        for (i, d) in chars.by_ref() {
            if d == c {
                end = Some(i);
                break;
            }
        }
        match end {
            Some(end) => found.push(statement[start + 1..end].to_owned()),
            None => break,
        }
    }
    found
}

/// Launch options for a newly chosen model: a neutral base that suits any model
/// (`--fit on` sizes the load to the graphics card, flash attention is left to
/// llama.cpp, the cache is the usual one, `--jinja` uses the model's own template,
/// which tool calls need), plus `--spec-type draft-mtp` only for a model that carries
/// its own draft layers. Never `-ngl` or `-ot`: they break `--fit`.
pub fn launch_args_for(draft_mtp: bool) -> Vec<String> {
    let mut args: Vec<String> = ["--fit", "on", "-fa", "auto", "--jinja"].iter().map(|s| s.to_string()).collect();
    if draft_mtp {
        args.extend(["--spec-type".to_owned(), "draft-mtp".to_owned()]);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Provider, Server};
    use crate::gguf::Value;

    const QWEN4_LIKE: &str = "{%- set reasoning_effort = reasoning_effort | default(none) -%}\n\
{%- if reasoning_effort is not none and reasoning_effort not in ('xhigh', 'high', 'low', 'off') -%}\n\
    {{- raise_exception('Unexpected reasoning effort ' ~ reasoning_effort ~ '. Supported efforts are xhigh, high, low and off.') -}}\n\
{%- endif -%}\n\
{%- set effort = reasoning_effort if reasoning_effort is not none else 'high' -%}\n\
{%- if reasoning_effort == 'off' -%}x{%- endif -%}\n\
{{- '<|im_start|>system\\n' + 'Reasoning effort is set to ' + effort + '.' -}}\n\
{%- if message.role == 'user' and 'medium' -%}{%- endif -%}";

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reasoning_levels_come_from_the_template_statements_that_name_them() {
        let (levels, lowest) = reasoning_levels(Some(QWEN4_LIKE));
        assert_eq!(levels, Provider::default().reasoning_levels, "Qwen4's levels must match the defaults");
        assert_eq!(lowest.as_deref(), Some("off"));
        // 'medium' appears in the template, but not where reasoning_effort is.
        assert!(!levels.contains(&"medium".to_owned()));

        let gpt_oss = "{%- if not reasoning_effort is defined %}{%- set reasoning_effort = \"medium\" %}{%- endif %}{{- \"Reasoning: \" + reasoning_effort + \"\\n\\n\" }}";
        assert_eq!(reasoning_levels(Some(gpt_oss)), (strings(&["medium"]), None));
        let none_of_it = "{%- if enable_thinking -%}<think>{%- endif -%}{{ 'low' }}";
        assert_eq!(reasoning_levels(Some(none_of_it)), (Vec::new(), None));
        assert_eq!(reasoning_levels(None), (Vec::new(), None));
        // Unfinished tags and quotes do not loop or panic.
        assert_eq!(reasoning_levels(Some("{% reasoning_effort == 'low")), (Vec::new(), None));
        assert_eq!(reasoning_levels(Some("{{ reasoning_effort }} {% x == 'low")).0, Vec::<String>::new());
    }

    #[test]
    fn new_models_get_a_neutral_base_and_draft_layers_only_when_they_have_them() {
        let plain = launch_args_for(false);
        assert_eq!(plain, strings(&["--fit", "on", "-fa", "auto", "--jinja"]));
        let mtp = launch_args_for(true);
        assert_eq!(&mtp[..plain.len()], &plain[..]);
        assert_eq!(&mtp[plain.len()..], ["--spec-type", "draft-mtp"]);
        for args in [plain, mtp] {
            // Nothing of the owner's tuning, and nothing that breaks --fit.
            assert!(!args.iter().any(|a| a == "-ctk" || a == "-ctv" || a == "q8_0" || a == "-ngl" || a == "-ot"), "{args:?}");
        }
    }

    #[test]
    fn split_names_are_read_and_grouped() {
        assert_eq!(split_part("Big-UD-IQ4_XS-00002-of-00003.gguf"), Some(("Big-UD-IQ4_XS".into(), 2, 3)));
        assert_eq!(split_part("big-00001-of-00001.GGUF"), Some(("big".into(), 1, 1)));
        for not in ["big.gguf", "big-1-of-3.gguf", "big-00004-of-00003.gguf", "big-00000-of-00003.gguf", "-00001-of-00002.gguf", "big-00001-of-00002.bin"] {
            assert_eq!(split_part(not), None, "{not}");
        }
        let gb = 1u64 << 30;
        let files = vec![
            (PathBuf::from(r"C:\m\Big-00002-of-00003.gguf"), 2 * gb),
            (PathBuf::from(r"C:\m\Big-00001-of-00003.gguf"), 3 * gb),
            (PathBuf::from(r"C:\m\Big-00003-of-00003.gguf"), gb),
            (PathBuf::from(r"C:\m\Half-00002-of-00002.gguf"), gb),
            (PathBuf::from(r"C:\m\small.gguf"), gb / 2),
            (PathBuf::from(r"C:\m\mmproj-F16.gguf"), gb / 4),
            (PathBuf::from(r"C:\other\Big-00001-of-00003.gguf"), gb),
        ];
        let (models, images) = group_models(files);
        let paths: Vec<&str> = models.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(
            paths,
            [r"C:\m\Big-00001-of-00003.gguf", r"C:\m\Half-00001-of-00002.gguf", r"C:\m\small.gguf", r"C:\other\Big-00001-of-00003.gguf"]
        );
        assert_eq!((models[0].parts, models[0].parts_found, models[0].complete, models[0].size_mb), (3, 3, true, 6 * 1024));
        assert_eq!(models[0].name, "Big");
        assert_eq!((models[1].parts_found, models[1].complete), (1, false));
        assert_eq!((models[3].parts_found, models[3].complete), (1, false));
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].name, "mmproj-F16");
    }

    #[test]
    fn names_and_context_sizes() {
        let p = Path::new(r"C:\m\Qwen4-35B-A3B-UD-IQ4_XS-00001-of-00002.gguf");
        assert_eq!(model_name(Some("Qwen4-35B-A3B"), p), "qwen4-35b-a3b");
        assert_eq!(model_name(Some("  Llama 3.2 1B Instruct "), p), "llama-3.2-1b-instruct");
        assert_eq!(model_name(None, p), "qwen4-35b-a3b-ud-iq4_xs");
        assert_eq!(model_name(Some("!!!"), Path::new("x.gguf")), "local-model");
        let gb = 1u64 << 30;
        assert_eq!(context_for(20 * gb, Some(1_048_576)), 65536);
        assert_eq!(context_for(20 * gb, Some(8192)), 8192);
        assert_eq!(context_for(4 * gb, None), 32768);
        assert_eq!(context_for(gb, Some(131072)), 16384);
    }

    #[test]
    fn the_search_finds_files_within_its_depth_and_skips_links() {
        let dir = crate::test_dir("setup-search");
        let llama = dir.join("llama-b1").join("bin");
        std::fs::create_dir_all(&llama).unwrap();
        std::fs::write(llama.join("llama-server.exe"), b"MZ").unwrap();
        let models = dir.join("models").join("org").join("repo");
        gguf::write_test_file(&models.join("a-00001-of-00002.gguf"), &[]).unwrap();
        gguf::write_test_file(&models.join("a-00002-of-00002.gguf"), &[]).unwrap();
        gguf::write_test_file(&models.join("mmproj-a.gguf"), &[]).unwrap();
        let deep = dir.join("deep").join("1").join("2").join("3").join("4").join("5");
        gguf::write_test_file(&deep.join("too-deep.gguf"), &[]).unwrap();
        // A junction to the models folder: following it would list the model twice
        // (and one pointing upwards would go round for ever).
        let loop_link = dir.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&loop_link)
            .arg(&models)
            .output()
            .is_ok_and(|o| o.status.success());

        let found = search(&[Place::new(&dir, 4)], &[], Duration::from_secs(10));
        assert!(found.complete);
        assert_eq!(found.servers.len(), 1, "{:?}", found.servers);
        assert_eq!(found.models.len(), 1, "{:?}", found.models);
        assert!(found.models[0].path.ends_with("a-00001-of-00002.gguf") && found.models[0].complete);
        assert_eq!(found.mmproj.len(), 1);
        assert!(made, "the test junction could not be made");
        // Too little time to finish is reported, not hidden.
        let rushed = search(&[Place::new(&dir, 4)], &[], Duration::ZERO);
        assert!(!rushed.complete);
        // The folders on PATH are looked at directly.
        let on_path = search(&[], &[llama.clone()], Duration::from_secs(5));
        assert_eq!(on_path.servers.len(), 1);
        if made {
            let _ = std::fs::remove_dir(&loop_link);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn fake_model(path: &Path, arch: &str, extra: &[(&str, Value)]) {
        let mut values: Vec<(String, Value)> = vec![
            ("general.architecture".into(), Value::Text(arch.into())),
        ];
        for (k, v) in extra {
            values.push((k.replace("ARCH", arch), v.clone()));
        }
        let refs: Vec<(&str, Value)> = values.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        gguf::write_test_file(path, &refs).unwrap();
    }

    #[test]
    fn a_plan_suits_the_model_and_refuses_wrong_files() {
        let dir = crate::test_dir("setup-plan");
        let exe = dir.join("llama-server.exe");
        std::fs::write(&exe, b"MZ fake").unwrap();
        let small = dir.join("small.gguf");
        fake_model(
            &small,
            "llama",
            &[
                ("general.name", Value::Text("Small Chat 1B".into())),
                ("ARCH.context_length", Value::Int(8192)),
                ("tokenizer.chat_template", Value::Text("{{ messages }}".into())),
            ],
        );
        let image = dir.join("mmproj-small.gguf");
        fake_model(&image, "clip", &[("general.type", Value::Text("mmproj".into()))]);
        let cfg = Config::default();
        let choice = |server: &Path, model: &Path, mmproj: Option<&Path>| Choice {
            server: server.to_path_buf(),
            model: model.to_path_buf(),
            mmproj: mmproj.map(Path::to_path_buf),
        };

        let a = plan(&cfg, &choice(&exe, &small, Some(&image))).unwrap();
        assert_eq!(a.model_name, "small-chat-1b");
        assert_eq!((a.context_window, a.max_output_tokens), (8192, 2048));
        assert!(a.reasoning_levels.is_empty());
        assert!(!a.draft_mtp && !a.extra_args.iter().any(|x| x == "draft-mtp"));
        assert!(a.extra_args.windows(2).any(|w| w == ["--fit", "on"]));
        assert_eq!(a.mmproj, display(&image));
        let keys: Vec<&str> = a.changes.iter().map(|(k, _)| k.as_str()).collect();
        assert!(keys.contains(&"provider.reasoning_levels") && keys.contains(&"server.alias"));
        // The whole plan is accepted by the config writer.
        let mut check_cfg = Config::default();
        for (k, v) in &a.changes {
            check_cfg.set(k, v).unwrap();
        }
        assert!(check_cfg.provider.reasoning_levels.is_empty());

        // Wrong kinds of file.
        let err = |c: Choice| format!("{:#}", plan(&cfg, &c).unwrap_err());
        assert!(err(choice(&small, &small, None)).contains("not a Windows program"));
        assert!(err(choice(&exe, &image, None)).contains("image file (mmproj), not a model"));
        assert!(err(choice(&exe, &small, Some(&small))).contains("not an image file"));
        assert!(err(choice(&exe, &dir.join("nope.gguf"), None)).contains("was not found"));
        let text = dir.join("notes.gguf");
        std::fs::write(&text, b"hello").unwrap();
        assert!(err(choice(&exe, &text, None)).contains("not a GGUF file"));
        assert!(err(choice(&exe, &exe, None)).contains("not a GGUF model file"));
        // A folder holding llama-server.exe is taken as that program.
        assert_eq!(plan(&cfg, &choice(&dir, &small, None)).unwrap().server, display(&exe));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_later_split_part_is_resolved_to_part_one_and_all_parts_must_be_there() {
        let dir = crate::test_dir("setup-split");
        let exe = dir.join("llama-server.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let part = |n: u32| dir.join(part_name("Qwen4-35B-A3B-UD-IQ4_XS", n, 3));
        fake_model(
            &part(1),
            "qwen4exp",
            &[
                ("general.name", Value::Text("Qwen4-35B-A3B".into())),
                ("ARCH.context_length", Value::Int(1_048_576)),
                ("ARCH.nextn_predict_layers", Value::Int(1)),
                ("tokenizer.chat_template", Value::Text(QWEN4_LIKE.into())),
                ("split.count", Value::Int(3)),
            ],
        );
        gguf::write_test_file(&part(2), &[("split.no", Value::Int(1))]).unwrap();
        let choice = Choice { server: exe.clone(), model: part(2), mmproj: None };
        let err = format!("{:#}", plan(&Config::default(), &choice).unwrap_err());
        assert!(err.contains("split into 3 files") && err.contains("00003-of-00003"), "{err}");

        gguf::write_test_file(&part(3), &[("split.no", Value::Int(2))]).unwrap();
        let a = plan(&Config::default(), &choice).unwrap();
        assert_eq!(a.model, display(&part(1)));
        assert!(a.draft_mtp);
        assert_eq!(a.extra_args, launch_args_for(true));
        assert_eq!(a.reasoning_levels, Provider::default().reasoning_levels);
        assert_eq!(a.minimal_effort, "off");
        assert_eq!(a.model_name, "qwen4-35b-a3b");
        // The fake file is tiny, so the context is the small-model size.
        assert_eq!(a.context_window, 16384);

        // Choosing the model already configured keeps everything tuned for it.
        let mut cfg = Config::default();
        cfg.server.model_path = display(&part(1));
        cfg.server.alias = "custom-alias".into();
        cfg.server.extra_args.push("--no-mmap".into());
        cfg.provider.context_window = 65536;
        cfg.provider.reasoning_levels = strings(&["minimal", "high"]);
        cfg.provider.minimal_effort = "none".into();
        let again = plan(&cfg, &choice).unwrap();
        assert_eq!((again.model_name.as_str(), again.context_window, again.max_output_tokens), ("custom-alias", 65536, 16384));
        assert_eq!(again.extra_args, cfg.server.extra_args);
        assert_eq!(again.reasoning_levels, cfg.provider.reasoning_levels);
        assert_eq!(again.minimal_effort, "none");
        // So the owner's own config comes back identical.
        let mut owner = Config::default();
        owner.server.model_path = display(&part(1));
        let same = plan(&owner, &choice).unwrap();
        assert_eq!(same.model_name, "qwen4-35b-a3b");
        assert_eq!(same.extra_args, Server::default().extra_args);
        assert_eq!(same.reasoning_levels, Provider::default().reasoning_levels);
        assert_eq!(same.minimal_effort, "off");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_image_file_made_for_another_model_is_refused_only_when_certain() {
        let dir = crate::test_dir("setup-image");
        let exe = dir.join("llama-server.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let model = dir.join("m.gguf");
        fake_model(&model, "qwen4exp", &[("ARCH.embedding_length", Value::Int(2048))]);
        let image = |name: &str, dim: Option<i64>| {
            let path = dir.join(name);
            let mut values = vec![("general.type", Value::Text("mmproj".into()))];
            if let Some(d) = dim {
                values.push(("clip.vision.projection_dim", Value::Int(d)));
            }
            fake_model(&path, "clip", &values);
            path
        };
        let try_with = |img: &Path| plan(&Config::default(), &Choice { server: exe.clone(), model: model.clone(), mmproj: Some(img.to_path_buf()) });
        assert!(try_with(&image("mmproj-right.gguf", Some(2048))).is_ok());
        let err = format!("{:#}", try_with(&image("mmproj-wrong.gguf", Some(4096))).unwrap_err());
        assert!(err.contains("made for a different model") && err.contains("4096") && err.contains("2048"), "{err}");
        // Without the number the files can't tell, so it is let through.
        assert!(try_with(&image("mmproj-unknown.gguf", None)).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_real_qwen4_image_file_fits_its_model() {
        let model = Path::new(r"C:\models\qwen4\UD-IQ4_XS\Qwen4-35B-A3B-abliterated-UD-IQ4_XS-00001-of-00002.gguf");
        let image = Path::new(r"C:\models\qwen4\mmproj-BF16.gguf");
        if !model.is_file() || !image.is_file() {
            eprintln!("skipped: the Qwen4 files are not on this PC");
            return;
        }
        let (m, i) = (gguf::read_header(model).unwrap(), gguf::read_header(image).unwrap());
        assert_eq!(m.arch_number("embedding_length"), Some(2048));
        assert_eq!(i.number("clip.vision.projection_dim"), Some(2048));
        assert_eq!(image_fits(&m, &i), Ok(()));
    }

    #[test]
    fn fresh_profile_has_no_preset_model() {
        let cfg = Config::default();
        assert!(cfg.provider.model.is_empty());
        assert!(cfg.server.alias.is_empty());
        assert!(cfg.server.model_path.is_empty());
        assert!(cfg.server.mmproj_path.is_empty());
        assert!(check(&cfg).needed);
    }

    #[test]
    fn setup_is_needed_only_for_a_local_server_with_missing_files() {
        let dir = crate::test_dir("setup-check");
        let exe = dir.join("llama-server.exe");
        let model = dir.join("m.gguf");
        std::fs::write(&exe, b"MZ").unwrap();
        std::fs::write(&model, b"GGUF").unwrap();
        let mut cfg = Config::default();
        cfg.server.exe = display(&exe);
        cfg.server.model_path = display(&model);
        cfg.server.mmproj_path = String::new();
        let c = check(&cfg);
        assert!(!c.needed && c.files.server.found && c.files.model.found && !c.files.mmproj.found);
        cfg.server.model_path = display(&dir.join("gone.gguf"));
        let c = check(&cfg);
        assert!(c.needed && c.message.contains("model file was not found"), "{}", c.message);
        cfg.provider.base_url = "https://api.example.com/v1".into();
        assert!(!check(&cfg).needed);
        cfg.provider.base_url = Provider::default().base_url;
        cfg.server.model_path = display(&model);
        cfg.server.mmproj_path = display(&dir.join("gone-mmproj.gguf"));
        let c = check(&cfg);
        assert!(c.needed && c.message.contains("image file was not found"), "{}", c.message);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
