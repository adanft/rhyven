//! Bounded system icon lookup and raster decoding.
//!
//! Named icons follow Noctalia's local theme traversal. Only bounded local
//! regular files cross into the decoder.

use super::cairo::{
    CairoSurface, cairo_create, cairo_destroy, cairo_image_surface_create,
    cairo_image_surface_get_data, cairo_image_surface_get_stride, cairo_status,
    cairo_surface_destroy, cairo_surface_flush, cairo_surface_status,
};
use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ICON_DIMENSION: u32 = 512;
const MAX_TARGET_PIXELS: u32 = 512 * 512;
const MAX_SOURCE_ICON_DIMENSION: u32 = 4096;
const MAX_SOURCE_ICON_PIXELS: u32 = MAX_SOURCE_ICON_DIMENSION * MAX_SOURCE_ICON_DIMENSION;

#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_object_unref(object: *mut c_void);
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_free(memory: *mut c_void);
    fn g_key_file_new() -> *mut c_void;
    fn g_key_file_load_from_file(
        key_file: *mut c_void,
        file: *const c_char,
        flags: c_int,
        error: *mut *mut c_void,
    ) -> c_int;
    fn g_key_file_get_string(
        key_file: *mut c_void,
        group_name: *const c_char,
        key: *const c_char,
        error: *mut *mut c_void,
    ) -> *mut c_char;
    fn g_key_file_free(key_file: *mut c_void);
}

#[repr(C)]
struct PngImage {
    opaque: *mut c_void,
    version: u32,
    width: u32,
    height: u32,
    format: u32,
    flags: u32,
    colormap_entries: u32,
    warning_or_error: u32,
    message: [c_char; 64],
}

#[repr(C)]
struct RsvgRectangle {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

const PNG_IMAGE_VERSION: u32 = 1;
const PNG_FORMAT_RGBA: u32 = 0x03;
const CAIRO_FORMAT_ARGB32: c_int = 0;
const CAIRO_STATUS_SUCCESS: c_int = 0;

#[link(name = "png16")]
unsafe extern "C" {
    fn png_image_begin_read_from_memory(
        image: *mut PngImage,
        memory: *const c_void,
        size: usize,
    ) -> c_int;
    fn png_image_finish_read(
        image: *mut PngImage,
        background: *const c_void,
        buffer: *mut c_void,
        row_stride: i32,
        colormap: *mut c_void,
    ) -> c_int;
    fn png_image_free(image: *mut PngImage);
}

#[link(name = "rsvg-2")]
unsafe extern "C" {
    fn rsvg_handle_new_from_data(
        data: *const u8,
        data_len: usize,
        error: *mut *mut c_void,
    ) -> *mut c_void;
    fn rsvg_handle_render_document(
        handle: *mut c_void,
        context: *mut c_void,
        viewport: *const RsvgRectangle,
        error: *mut *mut c_void,
    ) -> c_int;
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct IconSearchDir {
    path: PathBuf,
    size: i32,
    scalable: bool,
}

#[derive(Clone)]
struct IconThemePlan {
    base_dirs: Vec<PathBuf>,
    search_dirs: Vec<IconSearchDir>,
    pixmap_dirs: Vec<PathBuf>,
    active_theme: String,
    signature: String,
}

struct IconThemeState {
    initialized: bool,
    generation: u64,
    plan: IconThemePlan,
    cache: HashMap<(String, i32), PathBuf>,
}

impl Default for IconThemeState {
    fn default() -> Self {
        Self {
            initialized: false,
            generation: 1,
            plan: IconThemePlan {
                base_dirs: Vec::new(),
                search_dirs: Vec::new(),
                pixmap_dirs: Vec::new(),
                active_theme: String::new(),
                signature: String::new(),
            },
            cache: HashMap::new(),
        }
    }
}

fn theme_state() -> &'static Mutex<IconThemeState> {
    static STATE: OnceLock<Mutex<IconThemeState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(IconThemeState::default()))
}

/// Straight-alpha RGBA8 pixels ready to upload for application icon rendering.
///
/// The application-image shader premultiplies sampled RGB by alpha before blending.
pub struct IconPixels {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

/// Resolves a local icon path with Noctalia's active-theme policy.
pub fn resolve(name: &str, requested_size: i32) -> Result<Option<PathBuf>, String> {
    if name.is_empty() {
        return Ok(None);
    }
    if name.starts_with('/') {
        return Ok(canonical_regular_icon_file(Path::new(name)));
    }
    let Ok(mut state) = theme_state().lock() else {
        return Err("icon theme state lock is poisoned".into());
    };
    ensure_theme_state(&mut state);
    let key = (name.to_owned(), requested_size.max(0));
    if let Some(path) = state.cache.get(&key) {
        return Ok(Some(path.clone()));
    }
    let path = find_icon(&state.plan, name, requested_size)?;
    if let Some(path) = &path {
        state.cache.insert(key, path.clone());
    }
    Ok(path)
}

/// Rebuilds shared theme state when its Noctalia-derived filesystem signature changes.
pub fn check_theme_changed() -> bool {
    let Ok(mut state) = theme_state().lock() else {
        return false;
    };
    let next = build_theme_plan();
    if !state.initialized {
        state.plan = next;
        state.initialized = true;
        return false;
    }
    replace_plan_if_changed(&mut state, next)
}

fn ensure_theme_state(state: &mut IconThemeState) {
    if !state.initialized {
        state.plan = build_theme_plan();
        state.initialized = true;
    }
}

fn replace_plan_if_changed(state: &mut IconThemeState, next: IconThemePlan) -> bool {
    if next.signature == state.plan.signature {
        return false;
    }
    state.plan = next;
    state.cache.clear();
    state.generation = state.generation.saturating_add(1);
    true
}

fn trim_and_unquote(value: &str) -> String {
    value
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_owned()
}

fn split_list(value: &str, separator: char) -> Vec<String> {
    value
        .split(separator)
        .map(trim_and_unquote)
        .filter(|value| !value.is_empty())
        .collect()
}

fn push_unique<T: PartialEq>(values: &mut Vec<T>, value: T) {
    if !values.contains(&value) {
        values.push(value);
    }
}

fn xdg_data_dirs(
    home: Option<&Path>,
    data_home: Option<&str>,
    data_dirs: Option<&str>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(data_home) = data_home.filter(|value| !value.is_empty()) {
        push_unique(&mut dirs, PathBuf::from(data_home));
    } else if let Some(home) = home {
        push_unique(&mut dirs, home.join(".local/share"));
    }
    match data_dirs.filter(|value| !value.is_empty()) {
        Some(data_dirs) => {
            for dir in split_list(data_dirs, ':') {
                push_unique(&mut dirs, PathBuf::from(dir));
            }
        }
        None => {
            push_unique(&mut dirs, PathBuf::from("/usr/local/share"));
            push_unique(&mut dirs, PathBuf::from("/usr/share"));
        }
    }
    dirs
}

fn icon_base_dirs(data_dirs: &[PathBuf], home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(data_home) = data_dirs.first() {
        push_unique(&mut roots, data_home.join("icons"));
    }
    if let Some(home) = home {
        push_unique(&mut roots, home.join(".icons"));
    }
    for data_dir in data_dirs.iter().skip(1) {
        push_unique(&mut roots, data_dir.join("icons"));
    }
    roots
}

fn pixmap_dirs(data_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for data_dir in data_dirs {
        push_unique(&mut roots, data_dir.join("pixmaps"));
    }
    roots
}

fn read_gsettings_icon_theme() -> Option<String> {
    super::settings::string(c"org.gnome.desktop.interface", c"icon-theme")
        .map(|value| trim_and_unquote(&value))
        .filter(|value| !value.is_empty())
}

fn key_file_icon_theme(path: &Path) -> Option<String> {
    let path = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: GKeyFile owns its allocation; the C strings live through each synchronous call.
    unsafe {
        let key_file = g_key_file_new();
        if key_file.is_null() {
            return None;
        }
        let loaded =
            g_key_file_load_from_file(key_file, path.as_ptr(), 0, std::ptr::null_mut()) != 0;
        let raw = if loaded {
            g_key_file_get_string(
                key_file,
                c"Settings".as_ptr(),
                c"gtk-icon-theme-name".as_ptr(),
                std::ptr::null_mut(),
            )
        } else {
            std::ptr::null_mut()
        };
        let value = (!raw.is_null())
            .then(|| CStr::from_ptr(raw).to_str().ok().map(trim_and_unquote))
            .flatten();
        if !raw.is_null() {
            g_free(raw.cast());
        }
        g_key_file_free(key_file);
        value.filter(|value| !value.is_empty())
    }
}

fn theme_candidates(home: Option<&Path>) -> Vec<String> {
    let gtk3 =
        home.and_then(|home| key_file_icon_theme(&home.join(".config/gtk-3.0/settings.ini")));
    let gtk4 =
        home.and_then(|home| key_file_icon_theme(&home.join(".config/gtk-4.0/settings.ini")));
    ordered_theme_candidates(read_gsettings_icon_theme(), gtk3, gtk4)
}

fn ordered_theme_candidates(
    gsettings: Option<String>,
    gtk3: Option<String>,
    gtk4: Option<String>,
) -> Vec<String> {
    [gsettings, gtk3, gtk4].into_iter().flatten().collect()
}

fn size_from_dir_name(name: &str) -> i32 {
    if name.contains("scalable") {
        return 0;
    }
    let digits: String = name
        .chars()
        .skip_while(|character| !character.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().unwrap_or(0)
}

fn parse_index_theme(theme_root: &Path) -> (Vec<IconSearchDir>, Vec<String>) {
    let Ok(contents) = fs::read_to_string(theme_root.join("index.theme")) else {
        return (Vec::new(), Vec::new());
    };
    let mut names = Vec::new();
    let mut inherits = Vec::new();
    let mut entries: HashMap<String, (i32, i32, bool)> = HashMap::new();
    let mut section = String::new();
    for raw_line in contents.lines() {
        let line = raw_line.trim_end_matches(['\r', ' ']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            section = line
                .strip_prefix('[')
                .and_then(|value| value.strip_suffix(']'))
                .unwrap_or_default()
                .to_owned();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if section == "Icon Theme" {
            if key == "Directories" {
                for name in split_list(value, ',') {
                    entries.entry(name.clone()).or_insert((0, 0, false));
                    names.push(name);
                }
            } else if key == "Inherits" {
                inherits.extend(split_list(value, ','));
            }
        } else if let Some(entry) = entries.get_mut(&section) {
            match key {
                "Size" => entry.0 = value.parse().unwrap_or(0),
                "MaxSize" => entry.1 = value.parse().unwrap_or(0),
                "Type" => entry.2 = value == "Scalable" || value == "Threshold",
                _ => {}
            }
        }
    }
    names.sort_by(|left, right| {
        let left = entries.get(left).copied().unwrap_or_default();
        let right = entries.get(right).copied().unwrap_or_default();
        right
            .2
            .cmp(&left.2)
            .then_with(|| right.1.cmp(&left.1))
            .then_with(|| right.0.cmp(&left.0))
    });
    (
        names
            .into_iter()
            .map(|name| {
                let (size, _, scalable) = entries.get(&name).copied().unwrap_or_default();
                IconSearchDir {
                    path: PathBuf::from(name),
                    size,
                    scalable,
                }
            })
            .collect(),
        inherits,
    )
}

fn push_search_dir(dirs: &mut Vec<IconSearchDir>, dir: IconSearchDir) {
    if !dirs.iter().any(|existing| existing.path == dir.path) {
        dirs.push(dir);
    }
}

fn build_theme_search_paths(
    theme: &str,
    base_dirs: &[PathBuf],
    visited: &mut HashSet<String>,
    search_dirs: &mut Vec<IconSearchDir>,
) {
    if !visited.insert(theme.to_owned()) {
        return;
    }
    for base in base_dirs {
        let root = base.join(theme);
        if !root.is_dir() {
            continue;
        }
        let (dirs, inherits) = parse_index_theme(&root);
        if dirs.is_empty() {
            for path in [
                "scalable/apps",
                "256x256/apps",
                "128x128/apps",
                "64x64/apps",
                "48x48/apps",
                "32x32/apps",
            ] {
                push_search_dir(
                    search_dirs,
                    IconSearchDir {
                        path: root.join(path),
                        size: size_from_dir_name(path),
                        scalable: path.contains("scalable"),
                    },
                );
            }
        } else {
            for dir in dirs {
                push_search_dir(
                    search_dirs,
                    IconSearchDir {
                        path: root.join(dir.path),
                        size: dir.size,
                        scalable: dir.scalable,
                    },
                );
            }
        }
        for parent in inherits {
            build_theme_search_paths(&parent, base_dirs, visited, search_dirs);
        }
    }
}

fn path_signature(path: &Path) -> String {
    match fs::metadata(path).and_then(|metadata| metadata.modified()) {
        Ok(modified) => modified
            .duration_since(UNIX_EPOCH)
            .map(|duration| format!("{}:{}", duration.as_secs(), duration.subsec_nanos()))
            .unwrap_or_else(|_| "before-epoch".into()),
        Err(_) => "missing".into(),
    }
}

fn signature_for(plan: &IconThemePlan) -> String {
    let mut signature = format!("{}\n", plan.active_theme);
    for path in &plan.base_dirs {
        append_signature_path(&mut signature, "root:", path);
    }
    for dir in &plan.search_dirs {
        append_signature_path(&mut signature, "theme:", &dir.path);
    }
    for path in &plan.pixmap_dirs {
        append_signature_path(&mut signature, "pixmap:", path);
    }
    signature
}

fn append_signature_path(signature: &mut String, kind: &str, path: &Path) {
    signature.push_str(kind);
    signature.push_str(&path.display().to_string());
    signature.push(':');
    signature.push_str(&path_signature(path));
    signature.push('\n');
}

fn build_theme_plan() -> IconThemePlan {
    let home = env::var_os("HOME").map(PathBuf::from);
    let data_dirs = xdg_data_dirs(
        home.as_deref(),
        env::var("XDG_DATA_HOME").ok().as_deref(),
        env::var("XDG_DATA_DIRS").ok().as_deref(),
    );
    let base_dirs = icon_base_dirs(&data_dirs, home.as_deref());
    let pixmap_dirs = pixmap_dirs(&data_dirs);
    let mut search_dirs = Vec::new();
    let mut visited = HashSet::new();
    let mut active_theme = String::new();
    for candidate in theme_candidates(home.as_deref()) {
        if base_dirs.iter().any(|base| base.join(&candidate).is_dir()) {
            active_theme = candidate.clone();
            build_theme_search_paths(&candidate, &base_dirs, &mut visited, &mut search_dirs);
            break;
        }
    }
    build_theme_search_paths("hicolor", &base_dirs, &mut visited, &mut search_dirs);
    let mut plan = IconThemePlan {
        base_dirs,
        search_dirs,
        pixmap_dirs,
        active_theme,
        signature: String::new(),
    };
    plan.signature = signature_for(&plan);
    plan
}

fn candidate(path: PathBuf) -> Option<PathBuf> {
    canonical_regular_icon_file(&path)
}

fn find_icon(
    plan: &IconThemePlan,
    name: &str,
    target_size: i32,
) -> Result<Option<PathBuf>, String> {
    if target_size <= 0 {
        for dir in &plan.search_dirs {
            for extension in ["svg", "png"] {
                if let Some(path) = candidate(dir.path.join(format!("{name}.{extension}"))) {
                    return Ok(Some(path));
                }
            }
        }
    } else {
        for dir in &plan.search_dirs {
            if let Some(path) = candidate(dir.path.join(format!("{name}.svg"))) {
                return Ok(Some(path));
            }
        }
        let mut best: Option<(PathBuf, i32, bool)> = None;
        for dir in &plan.search_dirs {
            let Some(path) = candidate(dir.path.join(format!("{name}.png"))) else {
                continue;
            };
            let upscale = dir.size < target_size;
            let replace = match &best {
                None => true,
                Some((_, best_size, best_upscale)) if best_upscale != &upscale => !upscale,
                Some((_, best_size, _)) if upscale => dir.size > *best_size,
                Some((_, best_size, _)) => dir.size < *best_size,
            };
            if replace {
                best = Some((path, dir.size, upscale));
            }
        }
        if let Some((path, _, _)) = best {
            return Ok(Some(path));
        }
    }
    for dir in &plan.pixmap_dirs {
        for extension in ["svg", "png"] {
            if let Some(path) = candidate(dir.join(format!("{name}.{extension}"))) {
                return Ok(Some(path));
            }
        }
    }
    Ok(None)
}

/// Decodes an already-resolved regular PNG or SVG to the requested physical size.
pub fn decode(
    path: &Path,
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    validate_requested_size(requested_width, requested_height)?;
    if !regular_icon_file(path) {
        return Err("icon path is not a regular file".into());
    }
    let bytes = read_bounded(path)?;
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) if extension.eq_ignore_ascii_case("png") => {
            decode_png(&bytes, requested_width, requested_height)
        }
        Some(extension) if extension.eq_ignore_ascii_case("svg") => {
            decode_svg(&bytes, requested_width, requested_height)
        }
        _ => Err("icon format is not PNG or SVG".into()),
    }
}

fn validate_requested_size(width: u32, height: u32) -> Result<(), String> {
    let pixels = width
        .checked_mul(height)
        .ok_or("requested icon dimensions overflow")?;
    if width == 0
        || height == 0
        || width > MAX_ICON_DIMENSION
        || height > MAX_ICON_DIMENSION
        || pixels > MAX_TARGET_PIXELS
    {
        return Err("requested icon dimensions exceed the decoder limit".into());
    }
    Ok(())
}

fn regular_icon_file(path: &Path) -> bool {
    path.parent().is_some_and(path_without_directory_symlinks)
        && fs::symlink_metadata(path).is_ok_and(|metadata| {
            metadata.file_type().is_file() && metadata.len() <= MAX_FILE_BYTES
        })
}

/// Resolves theme aliases before admitting a bounded local regular file.
///
/// GTK icon themes commonly use symlinks for individual icons and inherited
/// size directories. The canonical path keeps the decoder's no-symlink input
/// boundary while accepting GTK's local file result.
fn canonical_regular_icon_file(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path)
        .ok()
        .filter(|path| regular_icon_file(path))
}

fn path_without_directory_symlinks(path: &Path) -> bool {
    let ancestors: Vec<_> = path.ancestors().collect();
    ancestors.into_iter().rev().all(|directory| {
        directory.as_os_str().is_empty()
            || fs::symlink_metadata(directory)
                .is_ok_and(|metadata| !metadata.file_type().is_symlink() && metadata.is_dir())
    })
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("cannot inspect icon {}: {error}", path.display()))?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err("icon file exceeds the file limit or is not regular".into());
    }
    let capacity =
        usize::try_from(metadata.len()).map_err(|_| "icon file length overflows memory size")?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(capacity)
        .map_err(|_| "cannot allocate icon input buffer")?;
    let mut file = File::open(path)
        .map_err(|error| format!("cannot open icon {}: {error}", path.display()))?;
    file.by_ref()
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read icon {}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("icon file exceeds the file limit".into());
    }
    Ok(bytes)
}

impl PngImage {
    fn new() -> Self {
        Self {
            opaque: std::ptr::null_mut(),
            version: PNG_IMAGE_VERSION,
            width: 0,
            height: 0,
            format: 0,
            flags: 0,
            colormap_entries: 0,
            warning_or_error: 0,
            message: [0; 64],
        }
    }
}

impl Drop for PngImage {
    fn drop(&mut self) {
        // SAFETY: libpng permits freeing an initialized png_image after any simplified API call.
        unsafe { png_image_free(self) };
    }
}

fn decode_png(
    bytes: &[u8],
    requested_width: u32,
    requested_height: u32,
) -> Result<IconPixels, String> {
    let mut image = PngImage::new();
    // SAFETY: `image` has the required initialization and `bytes` remains readable during this synchronous call.
    if unsafe {
        png_image_begin_read_from_memory(&raw mut image, bytes.as_ptr().cast(), bytes.len())
    } == 0
    {
        return Err("libpng could not read the icon header".into());
    }
    let (source_width, source_height) = (image.width, image.height);
    validate_source_size(source_width, source_height)?;
    let mut pixels = allocate_zeroed(rgba_byte_len(source_width, source_height)?)?;
    image.format = PNG_FORMAT_RGBA;
    // SAFETY: `pixels` is an RGBA8 buffer with the exact capacity required by the validated image dimensions.
    if unsafe {
        png_image_finish_read(
            &raw mut image,
            std::ptr::null(),
            pixels.as_mut_ptr().cast(),
            0,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err("libpng could not decode icon image".into());
    }
    let (width, height) = raster_target_size(
        source_width,
        source_height,
        requested_width,
        requested_height,
    )?;
    if (width, height) != (source_width, source_height) {
        pixels = downscale_straight_rgba(&pixels, source_width, source_height, width, height)?;
    }
    icon_from_straight_rgba(width, height, pixels)
}

fn contain_size(
    source_width: u32,
    source_height: u32,
    maximum_width: u32,
    maximum_height: u32,
) -> Result<(u32, u32), String> {
    if source_width == 0 || source_height == 0 || maximum_width == 0 || maximum_height == 0 {
        return Err("icon dimensions must be positive".into());
    }
    let width_limited = u64::from(maximum_width) * u64::from(source_height)
        <= u64::from(maximum_height) * u64::from(source_width);
    let (width, height) = if width_limited {
        let height = u64::from(source_height) * u64::from(maximum_width) / u64::from(source_width);
        (
            maximum_width,
            u32::try_from(height.max(1)).map_err(|_| "icon height overflows")?,
        )
    } else {
        let width = u64::from(source_width) * u64::from(maximum_height) / u64::from(source_height);
        (
            u32::try_from(width.max(1)).map_err(|_| "icon width overflows")?,
            maximum_height,
        )
    };
    Ok((width, height))
}

fn raster_target_size(
    source_width: u32,
    source_height: u32,
    requested_width: u32,
    requested_height: u32,
) -> Result<(u32, u32), String> {
    if source_width <= requested_width && source_height <= requested_height {
        return Ok((source_width, source_height));
    }
    contain_size(
        source_width,
        source_height,
        requested_width,
        requested_height,
    )
}

fn validate_source_size(width: u32, height: u32) -> Result<(), String> {
    let pixels = width
        .checked_mul(height)
        .ok_or("source icon dimensions overflow")?;
    if width == 0
        || height == 0
        || width > MAX_SOURCE_ICON_DIMENSION
        || height > MAX_SOURCE_ICON_DIMENSION
        || pixels > MAX_SOURCE_ICON_PIXELS
    {
        return Err("source icon dimensions exceed the decoder limit".into());
    }
    Ok(())
}

fn rgba_byte_len(width: u32, height: u32) -> Result<usize, String> {
    usize::try_from(width)
        .map_err(|_| "icon width overflows memory size")?
        .checked_mul(usize::try_from(height).map_err(|_| "icon height overflows memory size")?)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or("icon byte length overflows".into())
}

fn allocate_zeroed(length: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| "cannot allocate icon pixel buffer")?;
    bytes.resize(length, 0);
    Ok(bytes)
}

fn icon_from_straight_rgba(width: u32, height: u32, pixels: Vec<u8>) -> Result<IconPixels, String> {
    if pixels.len() != rgba_byte_len(width, height)? {
        return Err("icon pixel data has an unexpected size".into());
    }
    Ok(IconPixels {
        width: i32::try_from(width).map_err(|_| "icon width overflows")?,
        height: i32::try_from(height).map_err(|_| "icon height overflows")?,
        pixels,
    })
}

fn decode_svg(bytes: &[u8], width: u32, height: u32) -> Result<IconPixels, String> {
    let (width, height) = svg_target_size(width, height);
    let width_i32 = i32::try_from(width).map_err(|_| "icon width overflows")?;
    let height_i32 = i32::try_from(height).map_err(|_| "icon height overflows")?;
    // SAFETY: `bytes` remains readable during the synchronous librsvg constructor and no base URI is supplied.
    let handle =
        unsafe { rsvg_handle_new_from_data(bytes.as_ptr(), bytes.len(), std::ptr::null_mut()) };
    if handle.is_null() {
        return Err("librsvg could not load icon image".into());
    }
    // SAFETY: Cairo creates a new surface or error surface for the validated positive dimensions.
    let surface = unsafe { cairo_image_surface_create(CAIRO_FORMAT_ARGB32, width_i32, height_i32) };
    if surface.is_null() {
        // SAFETY: `handle` is an owned GObject returned by librsvg.
        unsafe { g_object_unref(handle) };
        return Err("Cairo could not create icon surface".into());
    }
    // SAFETY: `surface` remains live until the cleanup below.
    if unsafe { cairo_surface_status(surface) } != CAIRO_STATUS_SUCCESS {
        // SAFETY: Both objects are exclusively owned by this function.
        unsafe {
            cairo_surface_destroy(surface);
            g_object_unref(handle)
        };
        return Err("Cairo could not allocate icon surface".into());
    }
    // SAFETY: `surface` is a live Cairo image surface.
    let context = unsafe { cairo_create(surface) };
    if context.is_null() {
        // SAFETY: Both objects are exclusively owned by this function.
        unsafe {
            cairo_surface_destroy(surface);
            g_object_unref(handle)
        };
        return Err("Cairo could not create icon context".into());
    }
    let viewport = RsvgRectangle {
        x: 0.0,
        y: 0.0,
        width: f64::from(width),
        height: f64::from(height),
    };
    // SAFETY: The handle, context, and viewport remain valid for the synchronous render call.
    let rendered = unsafe {
        rsvg_handle_render_document(
            handle,
            context.cast(),
            &raw const viewport,
            std::ptr::null_mut(),
        )
    } != 0;
    // SAFETY: The context and surface remain live while their status is queried.
    let succeeded = rendered
        && unsafe { cairo_status(context) } == CAIRO_STATUS_SUCCESS
        && unsafe { cairo_surface_status(surface) } == CAIRO_STATUS_SUCCESS;
    let result = if succeeded {
        copy_cairo_argb32(surface, width, height)
    } else {
        Err("librsvg could not render icon image".into())
    };
    // SAFETY: The context, surface, and handle are exclusively owned by this function.
    unsafe {
        cairo_destroy(context);
        cairo_surface_destroy(surface);
        g_object_unref(handle)
    };
    result
}

fn svg_target_size(requested_width: u32, requested_height: u32) -> (u32, u32) {
    (requested_width, requested_height)
}

fn copy_cairo_argb32(
    surface: *mut CairoSurface,
    width: u32,
    height: u32,
) -> Result<IconPixels, String> {
    // SAFETY: `surface` is live and flushing makes completed Cairo writes visible to its image data.
    unsafe { cairo_surface_flush(surface) };
    // SAFETY: `surface` remains live during this data copy.
    let stride = unsafe { cairo_image_surface_get_stride(surface) };
    let stride = usize::try_from(stride).map_err(|_| "Cairo icon row stride is invalid")?;
    let row_bytes = usize::try_from(width)
        .map_err(|_| "icon width overflows memory size")?
        .checked_mul(4)
        .ok_or("icon row length overflows")?;
    let source_len = stride
        .checked_mul(usize::try_from(height).map_err(|_| "icon height overflows memory size")?)
        .ok_or("Cairo icon byte length overflows")?;
    if stride < row_bytes {
        return Err("Cairo icon row stride is invalid".into());
    }
    // SAFETY: A live Cairo image surface exposes `stride * height` bytes after flush.
    let data = unsafe { cairo_image_surface_get_data(surface) };
    if data.is_null() {
        return Err("Cairo icon pixels are unavailable".into());
    }
    // SAFETY: `data` points to the readable surface storage described above.
    let source = unsafe { std::slice::from_raw_parts(data, source_len) };
    let mut pixels = allocate_zeroed(rgba_byte_len(width, height)?)?;
    for (source_row, target_row) in source
        .chunks_exact(stride)
        .zip(pixels.chunks_exact_mut(row_bytes))
    {
        for (source_pixel, target_pixel) in source_row[..row_bytes]
            .chunks_exact(4)
            .zip(target_row.chunks_exact_mut(4))
        {
            target_pixel.copy_from_slice(&cairo_argb32_to_straight_rgba(source_pixel));
        }
    }
    Ok(IconPixels {
        width: i32::try_from(width).map_err(|_| "icon width overflows")?,
        height: i32::try_from(height).map_err(|_| "icon height overflows")?,
        pixels,
    })
}

fn cairo_argb32_to_straight_rgba(pixel: &[u8]) -> [u8; 4] {
    #[cfg(target_endian = "little")]
    let &[blue, green, red, alpha] = pixel else {
        unreachable!("Cairo ARGB32 pixels are four bytes")
    };
    #[cfg(target_endian = "big")]
    let &[alpha, red, green, blue] = pixel else {
        unreachable!("Cairo ARGB32 pixels are four bytes")
    };
    [
        unpremultiply_component(red, alpha),
        unpremultiply_component(green, alpha),
        unpremultiply_component(blue, alpha),
        alpha,
    ]
}

fn unpremultiply_component(component: u8, alpha: u8) -> u8 {
    if alpha == 0 {
        return 0;
    }
    ((u16::from(component) * 255 + u16::from(alpha) / 2) / u16::from(alpha)).min(255) as u8
}

fn downscale_straight_rgba(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    target_width: u32,
    target_height: u32,
) -> Result<Vec<u8>, String> {
    if source.len() != rgba_byte_len(source_width, source_height)?
        || target_width == 0
        || target_height == 0
        || target_width > source_width
        || target_height > source_height
    {
        return Err("icon downscale dimensions are invalid".into());
    }
    let mut target = allocate_zeroed(rgba_byte_len(target_width, target_height)?)?;
    let x_scale = f64::from(source_width) / f64::from(target_width);
    let y_scale = f64::from(source_height) / f64::from(target_height);
    for target_y in 0..target_height {
        let y_start = f64::from(target_y) * y_scale;
        let y_end = f64::from(target_y + 1) * y_scale;
        for target_x in 0..target_width {
            let x_start = f64::from(target_x) * x_scale;
            let x_end = f64::from(target_x + 1) * x_scale;
            let mut alpha = 0.0;
            let mut rgb = [0.0; 3];
            for source_y in (y_start.floor() as u32)..(y_end.ceil() as u32).min(source_height) {
                let y_weight = (y_end.min(f64::from(source_y + 1))
                    - y_start.max(f64::from(source_y)))
                .max(0.0);
                for source_x in (x_start.floor() as u32)..(x_end.ceil() as u32).min(source_width) {
                    let weight = y_weight
                        * (x_end.min(f64::from(source_x + 1)) - x_start.max(f64::from(source_x)))
                            .max(0.0);
                    let index = rgba_offset(source_x, source_y, source_width)?;
                    let pixel = &source[index..index + 4];
                    let pixel_alpha = f64::from(pixel[3]) / 255.0;
                    alpha += pixel_alpha * weight;
                    for channel in 0..3 {
                        rgb[channel] += srgb_to_linear(pixel[channel]) * pixel_alpha * weight;
                    }
                }
            }
            let area = x_scale * y_scale;
            let alpha = alpha / area;
            let index = rgba_offset(target_x, target_y, target_width)?;
            if alpha > 0.0 {
                for channel in 0..3 {
                    target[index + channel] = linear_to_srgb(rgb[channel] / (area * alpha));
                }
            }
            target[index + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    Ok(target)
}

fn rgba_offset(x: u32, y: u32, width: u32) -> Result<usize, String> {
    usize::try_from(
        u64::from(y)
            .checked_mul(u64::from(width))
            .and_then(|offset| offset.checked_add(u64::from(x)))
            .and_then(|offset| offset.checked_mul(4))
            .ok_or("icon offset overflows")?,
    )
    .map_err(|_| "icon offset overflows".into())
}

fn srgb_to_linear(component: u8) -> f64 {
    let component = f64::from(component) / 255.0;
    if component <= 0.04045 {
        component / 12.92
    } else {
        ((component + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(component: f64) -> u8 {
    let component = component.clamp(0.0, 1.0);
    let component = if component <= 0.003_130_8 {
        component * 12.92
    } else {
        1.055 * component.powf(1.0 / 2.4) - 0.055
    };
    (component * 255.0).round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temporary_directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "wayface-icon-{name}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn write_index(root: &Path, body: &str) {
        fs::create_dir_all(root).unwrap();
        fs::write(root.join("index.theme"), body).unwrap();
    }

    fn plan(search_dirs: Vec<IconSearchDir>) -> IconThemePlan {
        let mut plan = IconThemePlan {
            base_dirs: Vec::new(),
            search_dirs,
            pixmap_dirs: Vec::new(),
            active_theme: "fixture".into(),
            signature: String::new(),
        };
        plan.signature = signature_for(&plan);
        plan
    }

    #[test]
    fn noctalia_xdg_roots_put_data_home_then_dot_icons_then_remaining_data_dirs() {
        let home = Path::new("/home/tester");
        let data = xdg_data_dirs(Some(home), Some("/data/home"), Some("/data/one:/data/two"));
        assert_eq!(
            data,
            vec![
                PathBuf::from("/data/home"),
                PathBuf::from("/data/one"),
                PathBuf::from("/data/two")
            ]
        );
        assert_eq!(
            icon_base_dirs(&data, Some(home)),
            vec![
                PathBuf::from("/data/home/icons"),
                PathBuf::from("/home/tester/.icons"),
                PathBuf::from("/data/one/icons"),
                PathBuf::from("/data/two/icons"),
            ]
        );
    }

    #[test]
    fn gsettings_then_gtk3_then_gtk4_is_the_candidate_order() {
        assert_eq!(
            ordered_theme_candidates(
                Some("canonical".into()),
                Some("gtk3".into()),
                Some("gtk4".into())
            ),
            vec!["canonical", "gtk3", "gtk4"]
        );
    }

    #[test]
    fn gtk_settings_compatibility_uses_gkeyfile() {
        let root = temporary_directory("settings");
        let settings = root.join("settings.ini");
        fs::write(
            &settings,
            "[Settings]\ngtk-icon-theme-name = 'compat-theme'\n",
        )
        .unwrap();
        assert_eq!(key_file_icon_theme(&settings), Some("compat-theme".into()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn parent_recursion_is_root_local_and_cycles_terminate() {
        let root = temporary_directory("parents");
        let icons = root.join("icons");
        write_index(
            &icons.join("Active"),
            "[Icon Theme]\nDirectories=48x48/apps\nInherits=Parent\n[48x48/apps]\nSize=48\n",
        );
        write_index(
            &icons.join("Parent"),
            "[Icon Theme]\nDirectories=64x64/apps\nInherits=Active\n[64x64/apps]\nSize=64\n",
        );
        let mut dirs = Vec::new();
        build_theme_search_paths("Active", &[icons], &mut HashSet::new(), &mut dirs);
        assert_eq!(
            dirs.iter()
                .map(|dir| dir.path.file_name().unwrap().to_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["apps", "apps"]
        );
        assert_eq!(dirs.len(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hicolor_is_appended_after_the_active_theme() {
        let root = temporary_directory("hicolor");
        let icons = root.join("icons");
        write_index(
            &icons.join("Active"),
            "[Icon Theme]\nDirectories=48x48/apps\n[48x48/apps]\nSize=48\n",
        );
        write_index(
            &icons.join("hicolor"),
            "[Icon Theme]\nDirectories=32x32/apps\n[32x32/apps]\nSize=32\n",
        );
        let mut dirs = Vec::new();
        let mut visited = HashSet::new();
        build_theme_search_paths(
            "Active",
            std::slice::from_ref(&icons),
            &mut visited,
            &mut dirs,
        );
        build_theme_search_paths("hicolor", &[icons], &mut visited, &mut dirs);
        assert!(dirs[0].path.to_string_lossy().contains("Active"));
        assert!(dirs[1].path.to_string_lossy().contains("hicolor"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_index_uses_noctalias_common_directory_order() {
        let root = temporary_directory("missing-index");
        let icons = root.join("icons");
        fs::create_dir_all(icons.join("Active")).unwrap();
        let mut dirs = Vec::new();
        build_theme_search_paths("Active", &[icons], &mut HashSet::new(), &mut dirs);
        assert_eq!(
            dirs.iter()
                .map(|dir| dir.path.strip_prefix(&root).unwrap().to_path_buf())
                .collect::<Vec<_>>(),
            vec![
                PathBuf::from("icons/Active/scalable/apps"),
                PathBuf::from("icons/Active/256x256/apps"),
                PathBuf::from("icons/Active/128x128/apps"),
                PathBuf::from("icons/Active/64x64/apps"),
                PathBuf::from("icons/Active/48x48/apps"),
                PathBuf::from("icons/Active/32x32/apps"),
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn svg_wins_and_png_uses_noctalia_size_selection() {
        let root = temporary_directory("sizes");
        let small = root.join("32x32/apps");
        let large = root.join("64x64/apps");
        fs::create_dir_all(&small).unwrap();
        fs::create_dir_all(&large).unwrap();
        fs::write(small.join("name.png"), []).unwrap();
        fs::write(large.join("name.png"), []).unwrap();
        let png_plan = plan(vec![
            IconSearchDir {
                path: small.clone(),
                size: 32,
                scalable: false,
            },
            IconSearchDir {
                path: large.clone(),
                size: 64,
                scalable: false,
            },
        ]);
        assert_eq!(
            find_icon(&png_plan, "name", 48).unwrap(),
            canonical_regular_icon_file(&large.join("name.png"))
        );
        fs::write(small.join("name.svg"), []).unwrap();
        assert_eq!(
            find_icon(&png_plan, "name", 48).unwrap(),
            canonical_regular_icon_file(&small.join("name.svg"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn theme_change_clears_the_positive_cache_and_advances_generation() {
        let first = plan(Vec::new());
        let mut state = IconThemeState {
            initialized: true,
            generation: 4,
            plan: first.clone(),
            cache: HashMap::from([(("name".into(), 48), PathBuf::from("/tmp/name.png"))]),
        };
        assert!(!replace_plan_if_changed(&mut state, first));
        let mut next = plan(Vec::new());
        next.active_theme = "replacement".into();
        next.signature = signature_for(&next);
        assert!(replace_plan_if_changed(&mut state, next));
        assert_eq!(state.generation, 5);
        assert!(state.cache.is_empty());
    }

    #[test]
    fn absolute_icon_paths_bypass_theme_lookup_but_keep_the_file_boundary() {
        let root = temporary_directory("absolute");
        let file = root.join("icon.png");
        fs::write(&file, []).unwrap();
        assert_eq!(
            resolve(file.to_str().unwrap(), 48).unwrap(),
            canonical_regular_icon_file(&file)
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_regular_bounded_files_are_accepted() {
        let root = temporary_directory("regular");
        assert!(!regular_icon_file(&root));
        let file = root.join("icon.png");
        fs::write(&file, []).unwrap();
        assert!(regular_icon_file(&file));
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn canonical_regular_icon_file_accepts_a_theme_style_symlink() {
        use std::os::unix::fs::symlink;

        let root = temporary_directory("symlink");
        let target = root.join("target.svg");
        let alias = root.join("icon.svg");
        let inherited_directory = root.join("Papirus");
        let inherited_alias = root.join("Papirus-Dark");
        let inherited_target = inherited_directory.join("inherited.svg");
        fs::write(&target, []).unwrap();
        fs::create_dir(&inherited_directory).unwrap();
        fs::write(&inherited_target, []).unwrap();
        symlink(&target, &alias).unwrap();
        symlink(&inherited_directory, &inherited_alias).unwrap();

        assert!(!regular_icon_file(&alias));
        assert_eq!(canonical_regular_icon_file(&alias), Some(target));
        assert!(!regular_icon_file(&inherited_alias.join("inherited.svg")));
        assert_eq!(
            canonical_regular_icon_file(&inherited_alias.join("inherited.svg")),
            Some(inherited_target)
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn decoder_rejects_invalid_requested_dimensions() {
        assert!(validate_requested_size(0, 1).is_err());
        assert!(validate_requested_size(513, 1).is_err());
        assert!(validate_requested_size(512, 512).is_ok());
    }

    #[test]
    fn png_straight_rgba_pixels_preserve_partial_alpha() {
        let pixels = vec![255, 128, 64, 128, 17, 34, 51, 0, 20, 40, 60, 255];
        let icon = icon_from_straight_rgba(3, 1, pixels.clone()).unwrap();

        assert_eq!(icon.pixels, pixels);
    }

    #[test]
    fn svg_argb32_conversion_unpremultiplies_partial_alpha_and_clears_transparent_rgb() {
        #[cfg(target_endian = "little")]
        let partial_alpha = [32, 64, 128, 128];
        #[cfg(target_endian = "big")]
        let partial_alpha = [128, 128, 64, 32];

        #[cfg(target_endian = "little")]
        let transparent = [17, 34, 51, 0];
        #[cfg(target_endian = "big")]
        let transparent = [0, 51, 34, 17];

        assert_eq!(
            cairo_argb32_to_straight_rgba(&partial_alpha),
            [255, 128, 64, 128]
        );
        assert_eq!(cairo_argb32_to_straight_rgba(&transparent), [0, 0, 0, 0]);
    }

    #[test]
    fn contain_size_preserves_aspect_ratio_in_physical_bounds() {
        assert_eq!(contain_size(200, 100, 48, 48), Ok((48, 24)));
        assert_eq!(contain_size(100, 200, 48, 48), Ok((24, 48)));
        assert_eq!(contain_size(16, 9, 50, 40), Ok((50, 28)));
    }

    #[test]
    fn contain_size_uses_the_requested_hidpi_pixel_bounds() {
        assert_eq!(contain_size(16, 16, 96, 96), Ok((96, 96)));
        assert_eq!(contain_size(16, 9, 96, 96), Ok((96, 54)));
    }

    #[test]
    fn svg_always_rasterizes_at_the_requested_physical_dimensions() {
        assert_eq!(svg_target_size(96, 54), (96, 54));
    }

    #[test]
    fn raster_icons_only_downscale_when_the_source_exceeds_the_target() {
        assert_eq!(raster_target_size(16, 9, 96, 96), Ok((16, 9)));
        assert_eq!(raster_target_size(200, 100, 48, 48), Ok((48, 24)));
        assert_eq!(raster_target_size(100, 200, 48, 48), Ok((24, 48)));
    }

    #[test]
    fn downscale_is_srgb_aware_and_alpha_correct_at_transparent_edges() {
        let grayscale =
            downscale_straight_rgba(&[0, 0, 0, 255, 255, 255, 255, 255], 2, 1, 1, 1).unwrap();
        assert_eq!(grayscale, vec![188, 188, 188, 255]);

        let edge = downscale_straight_rgba(&[255, 0, 0, 255, 0, 0, 255, 0], 2, 1, 1, 1).unwrap();
        let icon = icon_from_straight_rgba(1, 1, edge).unwrap();
        assert_eq!(icon.pixels, vec![255, 0, 0, 128]);
    }

    #[test]
    fn png_decoder_rejects_malformed_and_oversized_sources_before_allocation() {
        assert!(decode_png(b"not a png", 48, 48).is_err());
        assert!(validate_source_size(MAX_SOURCE_ICON_DIMENSION + 1, 1).is_err());
        assert!(validate_source_size(4096, 4096).is_ok());
    }

    #[test]
    fn bounded_input_read_rejects_files_over_the_limit() {
        let root = temporary_directory("bounded-read");
        let file = root.join("oversized.png");
        fs::write(
            &file,
            vec![0_u8; usize::try_from(MAX_FILE_BYTES + 1).unwrap()],
        )
        .unwrap();

        assert!(read_bounded(&file).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
