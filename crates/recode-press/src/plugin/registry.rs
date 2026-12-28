//! Persistent registry, immutable bundle snapshots, and SHA-256-bound grant enforcement for
//! Recodeing plugins (`<data_dir>/plugins/`).

use super::{
    InstalledPlugin, MANIFEST_FILE, PluginError, PluginManifest, PluginSource,
    compute_bundle_sha256, parse_manifest, validate_capability, validate_plugin_id,
};
use crate::{Press, PressError, PressingId, create_private_dir, files, now_ms};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_PLUGIN_FILES: usize = 256;
const MAX_PLUGIN_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PLUGIN_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

static REGISTRY_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn lock_registry() -> std::sync::MutexGuard<'static, ()> {
    REGISTRY_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RegistryFile {
    #[serde(default)]
    plugins: Vec<InstalledPlugin>,
}

/// Manages installed plugins, immutable bundle snapshots, and capability grants under
/// `<data_dir>/plugins/`.
pub struct PluginRegistry {
    root: PathBuf,
}

impl PluginRegistry {
    /// Opens (creating if needed with mode `0700`) the plugin registry under `data_dir`.
    pub fn open(data_dir: &Path) -> Result<Self, PluginError> {
        let root = data_dir.join("plugins");
        create_private_dir(&root)?;
        create_private_dir(&root.join("bundles"))?;
        create_private_dir(&root.join("stores"))?;
        Ok(Self { root })
    }

    /// Root plugins directory (`<data_dir>/plugins`).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path to a plugin's isolated SQLite store (`<data_dir>/plugins/stores/<id>.db`).
    pub fn store_path(&self, id: &str) -> Result<PathBuf, PluginError> {
        validate_plugin_id(id)?;
        Ok(self.root.join("stores").join(format!("{id}.db")))
    }

    /// Path to an immutable snapshot directory for `(id, bundle_sha256)`.
    pub fn bundle_dir(&self, id: &str, bundle_sha256: &str) -> Result<PathBuf, PluginError> {
        validate_plugin_id(id)?;
        if bundle_sha256.len() != 64 || !bundle_sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(PluginError::InvalidManifest(
                "invalid bundle digest".to_owned(),
            ));
        }
        Ok(self.root.join("bundles").join(id).join(bundle_sha256))
    }

    /// Lists all installed plugins sorted by id.
    pub fn list(&self) -> Result<Vec<InstalledPlugin>, PluginError> {
        let mut reg = self.read_registry()?;
        reg.plugins.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(reg.plugins)
    }

    /// Looks up one installed plugin by id.
    pub fn get(&self, id: &str) -> Result<InstalledPlugin, PluginError> {
        validate_plugin_id(id)?;
        self.read_registry()?
            .plugins
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| PluginError::NotFound(id.to_owned()))
    }

    /// Checks that `id` is installed, enabled, and currently granted `capability` for its active
    /// bundle digest.
    pub fn require_capability(
        &self,
        id: &str,
        capability: &str,
    ) -> Result<InstalledPlugin, PluginError> {
        let plugin = self.get(id)?;
        if !plugin.enabled {
            return Err(PluginError::Disabled(id.to_owned()));
        }
        if !plugin.has_capability(capability) {
            return Err(PluginError::CapabilityDenied {
                plugin: id.to_owned(),
                capability: capability.to_owned(),
            });
        }
        Ok(plugin)
    }

    /// Installs or updates a plugin from a local directory on disk (refusing symlinks and enforcing
    /// size/file limits).
    pub fn install_from_dir(
        &self,
        dir: &Path,
        approve: &[String],
        enable: bool,
    ) -> Result<InstalledPlugin, PluginError> {
        let canon = dir.canonicalize()?;
        let entries = collect_dir_files(&canon)?;
        let source = PluginSource::LocalDir { path: canon };
        self.install_bundle(entries, source, approve, enable)
    }

    /// Installs or updates a plugin directly from a Pressing version that contains `plugin.json`.
    pub fn install_from_pressing(
        &self,
        press: &Press,
        pressing_id: &PressingId,
        approve: &[String],
        enable: bool,
    ) -> Result<InstalledPlugin, PluginError> {
        let detail = press.get(pressing_id)?;
        let version = detail.summary.version;
        let files_list = detail
            .versions
            .iter()
            .find(|v| v.number == version)
            .map(|v| v.files.as_slice())
            .unwrap_or(&[]);
        let mut entries = BTreeMap::new();
        let mut total = 0u64;
        if files_list.len() > MAX_PLUGIN_FILES {
            return Err(PluginError::Limit(format!(
                "pressing has more than {MAX_PLUGIN_FILES} files"
            )));
        }
        for info in files_list {
            files::validate_path(&info.path)
                .map_err(|e| PluginError::InvalidManifest(format!("bad file path: {e}")))?;
            let opened = press.open_file(pressing_id, version, &info.path)?;
            let bytes = fs::read(&opened.blob)?;
            total = total.saturating_add(bytes.len() as u64);
            if bytes.len() as u64 > MAX_PLUGIN_FILE_BYTES || total > MAX_PLUGIN_TOTAL_BYTES {
                return Err(PluginError::Limit("pressing bundle too large".to_owned()));
            }
            entries.insert(info.path.clone(), bytes);
        }
        let source = PluginSource::Pressing {
            id: pressing_id.to_string(),
            version,
        };
        self.install_bundle(entries, source, approve, enable)
    }

    /// Hot-reloads an installed plugin from its recorded source. Existing grants carry over ONLY if
    /// the bundle digest is unchanged; any code/manifest change puts all requested capabilities
    /// into `pending_capabilities` until re-approved for the new digest.
    pub fn reload(&self, id: &str, press: Option<&Press>) -> Result<InstalledPlugin, PluginError> {
        let existing = self.get(id)?;
        match &existing.source {
            PluginSource::LocalDir { path } => self.install_from_dir(path, &[], existing.enabled),
            PluginSource::Pressing { id: pid, .. } => {
                let press = press.ok_or_else(|| {
                    PluginError::Store("pressings store unavailable for reload".to_owned())
                })?;
                let pressing_id = PressingId::parse(pid)?;
                self.install_from_pressing(press, &pressing_id, &[], existing.enabled)
            }
        }
    }

    /// Updates capability grants (always bound to the plugin's active `bundle_sha256`) and optional
    /// enabled state.
    pub fn update_grants(
        &self,
        id: &str,
        approve: &[String],
        revoke: &[String],
        enabled: Option<bool>,
    ) -> Result<InstalledPlugin, PluginError> {
        validate_plugin_id(id)?;
        let _guard = lock_registry();
        let mut reg = self.read_registry()?;
        let plugin = reg
            .plugins
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| PluginError::NotFound(id.to_owned()))?;

        let mut current: BTreeSet<String> = plugin.effective_capabilities().into_iter().collect();
        for raw in approve {
            let cap = validate_capability(raw)?;
            if !plugin.manifest.capabilities.contains(&cap) {
                return Err(PluginError::InvalidCapability(format!(
                    "{cap} is not declared by plugin `{id}`"
                )));
            }
            current.insert(cap);
        }
        for raw in revoke {
            let cap = validate_capability(raw)?;
            current.remove(&cap);
        }
        plugin.approved_capabilities = current.into_iter().collect();
        plugin.approved_sha256 = Some(plugin.bundle_sha256.clone());
        if let Some(en) = enabled {
            plugin.enabled = en;
        }
        plugin.updated_ms = now_ms();
        let updated = plugin.clone();
        self.write_registry(&reg)?;
        Ok(updated)
    }

    /// Enables or disables an installed plugin without modifying its capability grants.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<InstalledPlugin, PluginError> {
        validate_plugin_id(id)?;
        let _guard = lock_registry();
        let mut reg = self.read_registry()?;
        let plugin = reg
            .plugins
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| PluginError::NotFound(id.to_owned()))?;
        plugin.enabled = enabled;
        plugin.updated_ms = now_ms();
        let updated = plugin.clone();
        self.write_registry(&reg)?;
        Ok(updated)
    }

    /// Uninstalls a plugin, removing its bundle snapshots and optionally purging its SQLite DB.
    pub fn remove(&self, id: &str, purge_data: bool) -> Result<(), PluginError> {
        validate_plugin_id(id)?;
        let _guard = lock_registry();
        let mut reg = self.read_registry()?;
        let before = reg.plugins.len();
        reg.plugins.retain(|p| p.id != id);
        if reg.plugins.len() == before {
            return Err(PluginError::NotFound(id.to_owned()));
        }
        self.write_registry(&reg)?;
        let bundles_for_id = self.root.join("bundles").join(id);
        if bundles_for_id.exists() {
            let _ = fs::remove_dir_all(&bundles_for_id);
        }
        if purge_data {
            let db = self.store_path(id)?;
            for suffix in ["", "-wal", "-shm"] {
                let target = PathBuf::from(format!("{}{suffix}", db.display()));
                let _ = fs::remove_file(&target);
            }
        }
        Ok(())
    }

    /// Reads one file from an installed plugin's active immutable bundle snapshot.
    pub fn read_bundle_file(
        &self,
        id: &str,
        bundle_sha256: &str,
        rel_path: &str,
    ) -> Result<(String, Vec<u8>), PluginError> {
        files::validate_path(rel_path)
            .map_err(|e| PluginError::InvalidManifest(format!("invalid asset path: {e}")))?;
        let dir = self.bundle_dir(id, bundle_sha256)?;
        let full = dir.join(rel_path);
        let meta = fs::symlink_metadata(&full)?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(PluginError::NotFound(rel_path.to_owned()));
        }
        let bytes = fs::read(&full)?;
        let media = media_type_for_path(rel_path).to_owned();
        Ok((media, bytes))
    }

    fn install_bundle(
        &self,
        entries: BTreeMap<String, Vec<u8>>,
        source: PluginSource,
        approve: &[String],
        enable: bool,
    ) -> Result<InstalledPlugin, PluginError> {
        let manifest_bytes = entries.get(MANIFEST_FILE).ok_or_else(|| {
            PluginError::InvalidManifest(format!("bundle is missing `{MANIFEST_FILE}`"))
        })?;
        let manifest = parse_manifest(manifest_bytes)?;
        if let Some(ui) = &manifest.ui
            && !entries.contains_key(&ui.entry)
        {
            return Err(PluginError::InvalidManifest(format!(
                "ui.entry `{}` is missing from bundle",
                ui.entry
            )));
        }

        let bundle_sha256 = compute_bundle_sha256(&entries);
        let dest_dir = self.bundle_dir(&manifest.id, &bundle_sha256)?;
        let _guard = lock_registry();
        if !dest_dir.exists() {
            let parent_id_dir = self.root.join("bundles").join(&manifest.id);
            create_private_dir(&parent_id_dir)?;
            let mut nonce = [0u8; 6];
            getrandom::fill(&mut nonce).map_err(|e| {
                PluginError::Io(std::io::Error::other(format!("csprng failed: {e}")))
            })?;
            let tmp_dir = parent_id_dir.join(format!(".tmp-{}", hex::encode(nonce)));
            create_private_dir(&tmp_dir)?;
            let write_res = (|| -> Result<(), PluginError> {
                for (rel, bytes) in &entries {
                    let target = tmp_dir.join(rel);
                    if let Some(parent) = target.parent() {
                        create_private_dir(parent)?;
                    }
                    fs::write(&target, bytes)?;
                }
                Ok(())
            })();
            if let Err(err) = write_res {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err(err);
            }
            if let Err(err) = fs::rename(&tmp_dir, &dest_dir) {
                let _ = fs::remove_dir_all(&tmp_dir);
                if !dest_dir.exists() {
                    return Err(PluginError::Io(err));
                }
            }
        }

        let mut reg = self.read_registry()?;
        let now = now_ms();
        let mut approved_set: BTreeSet<String> = BTreeSet::new();
        // Carry over prior grants ONLY when digest is identical (strict SHA-256 binding).
        if let Some(prev) = reg.plugins.iter().find(|p| p.id == manifest.id)
            && prev.approved_sha256.as_deref() == Some(bundle_sha256.as_str())
        {
            approved_set.extend(prev.effective_capabilities());
        }
        for raw in approve {
            let cap = validate_capability(raw)?;
            if !manifest.capabilities.contains(&cap) {
                return Err(PluginError::InvalidCapability(format!(
                    "{cap} is not declared by plugin `{}`",
                    manifest.id
                )));
            }
            approved_set.insert(cap);
        }
        let approved_capabilities: Vec<String> = approved_set.into_iter().collect();
        let approved_sha256 = (!approved_capabilities.is_empty()).then(|| bundle_sha256.clone());

        let installed_ms = reg
            .plugins
            .iter()
            .find(|p| p.id == manifest.id)
            .map_or(now, |p| p.installed_ms);

        let record = InstalledPlugin {
            id: manifest.id.clone(),
            manifest,
            bundle_sha256,
            source,
            enabled: enable,
            approved_capabilities,
            approved_sha256,
            installed_ms,
            updated_ms: now,
        };
        if let Some(slot) = reg.plugins.iter_mut().find(|p| p.id == record.id) {
            *slot = record.clone();
        } else {
            reg.plugins.push(record.clone());
        }
        self.write_registry(&reg)?;
        Ok(record)
    }

    fn registry_path(&self) -> PathBuf {
        self.root.join("registry.json")
    }

    fn read_registry(&self) -> Result<RegistryFile, PluginError> {
        let path = self.registry_path();
        if !path.exists() {
            return Ok(RegistryFile::default());
        }
        let bytes = fs::read(&path)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn write_registry(&self, reg: &RegistryFile) -> Result<(), PluginError> {
        let path = self.registry_path();
        let mut nonce = [0u8; 6];
        getrandom::fill(&mut nonce)
            .map_err(|e| PluginError::Io(std::io::Error::other(format!("csprng failed: {e}"))))?;
        let tmp = self
            .root
            .join(format!("registry.{}.tmp", hex::encode(nonce)));
        let bytes = serde_json::to_vec_pretty(reg)?;
        fs::write(&tmp, &bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }
}

/// Checks whether a Pressing's latest version contains a valid `plugin.json` manifest.
pub fn pressing_plugin_manifest(
    press: &Press,
    id: &PressingId,
    version: u32,
) -> Result<Option<PluginManifest>, PressError> {
    let opened = match press.open_file(id, version, MANIFEST_FILE) {
        Ok(f) => f,
        Err(PressError::NotFound) => return Ok(None),
        Err(err) => return Err(err),
    };
    let bytes = fs::read(&opened.blob)?;
    Ok(parse_manifest(&bytes).ok())
}

fn collect_dir_files(root: &Path) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    let mut entries = BTreeMap::new();
    let mut stack = vec![PathBuf::new()];
    let mut total = 0u64;
    while let Some(rel_dir) = stack.pop() {
        let abs_dir = if rel_dir.as_os_str().is_empty() {
            root.to_path_buf()
        } else {
            root.join(&rel_dir)
        };
        let rd = fs::read_dir(&abs_dir)?;
        for entry in rd {
            let entry = entry?;
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') {
                continue;
            }
            let child_rel = if rel_dir.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                rel_dir.join(&name)
            };
            let abs = root.join(&child_rel);
            let meta = fs::symlink_metadata(&abs)?;
            if meta.file_type().is_symlink() {
                return Err(PluginError::InvalidManifest(format!(
                    "symlinks are forbidden in plugin bundles: {}",
                    child_rel.display()
                )));
            }
            if meta.is_dir() {
                stack.push(child_rel);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            if entries.len() >= MAX_PLUGIN_FILES {
                return Err(PluginError::Limit(format!(
                    "plugin bundle exceeds {MAX_PLUGIN_FILES} files"
                )));
            }
            if meta.len() > MAX_PLUGIN_FILE_BYTES {
                return Err(PluginError::Limit(format!(
                    "{} exceeds {} bytes",
                    child_rel.display(),
                    MAX_PLUGIN_FILE_BYTES
                )));
            }
            total = total.saturating_add(meta.len());
            if total > MAX_PLUGIN_TOTAL_BYTES {
                return Err(PluginError::Limit(format!(
                    "plugin bundle exceeds {MAX_PLUGIN_TOTAL_BYTES} total bytes"
                )));
            }
            let rel_posix = to_posix_rel(&child_rel)?;
            files::validate_path(&rel_posix).map_err(|e| {
                PluginError::InvalidManifest(format!("bad path `{rel_posix}`: {e}"))
            })?;
            entries.insert(rel_posix, fs::read(&abs)?);
        }
    }
    Ok(entries)
}

fn to_posix_rel(path: &Path) -> Result<String, PluginError> {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            _ => {
                return Err(PluginError::InvalidManifest(format!(
                    "invalid path {}",
                    path.display()
                )));
            }
        }
    }
    Ok(parts.join("/"))
}

fn media_type_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "wasm" => "application/wasm",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::super::PLUGIN_SCHEMA;
    use super::*;
    use recode_core::Coded;

    fn write_sample_plugin(dir: &Path, caps: &[&str], html: &str) {
        let manifest = serde_json::json!({
            "schema": PLUGIN_SCHEMA,
            "id": "acme.kanban",
            "version": "1.0.0",
            "title": "Kanban Board",
            "description": "Custom board plugin",
            "ui": { "entry": "index.html", "mount": "rail_item" },
            "capabilities": caps,
        });
        fs::write(
            dir.join("plugin.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(dir.join("index.html"), html).unwrap();
    }

    #[test]
    fn install_grant_and_sha256_invalidation_fail_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        write_sample_plugin(
            &src,
            &["storage", "reads:agents"],
            "<!DOCTYPE html><p>v1</p>",
        );

        let reg = PluginRegistry::open(&data).unwrap();
        let installed = reg.install_from_dir(&src, &[], true).unwrap();
        assert_eq!(installed.effective_capabilities(), Vec::<String>::new());
        assert_eq!(
            installed.pending_capabilities(),
            vec!["storage", "reads:agents"]
        );
        assert_eq!(
            reg.require_capability("acme.kanban", "storage")
                .unwrap_err()
                .code(),
            "capability_not_granted"
        );

        let granted = reg
            .update_grants("acme.kanban", &["storage".to_owned()], &[], None)
            .unwrap();
        assert_eq!(granted.effective_capabilities(), vec!["storage"]);
        assert_eq!(granted.pending_capabilities(), vec!["reads:agents"]);
        assert!(reg.require_capability("acme.kanban", "storage").is_ok());
        assert!(
            reg.require_capability("acme.kanban", "reads:agents")
                .is_err()
        );

        write_sample_plugin(
            &src,
            &["storage", "reads:agents", "sessions:spawn"],
            "<!DOCTYPE html><p>v2</p>",
        );
        let reloaded = reg.reload("acme.kanban", None).unwrap();
        assert_ne!(reloaded.bundle_sha256, installed.bundle_sha256);
        assert!(reloaded.effective_capabilities().is_empty());
        assert_eq!(
            reloaded.pending_capabilities(),
            vec!["storage", "reads:agents", "sessions:spawn"]
        );
        assert_eq!(
            reg.require_capability("acme.kanban", "storage")
                .unwrap_err()
                .code(),
            "capability_not_granted"
        );
    }

    #[test]
    fn rejects_invalid_network_hosts_and_ids() {
        assert!(validate_capability("network:api.github.com").is_ok());
        assert!(validate_capability("network:localhost").is_err());
        assert!(validate_capability("network:https://evil.com").is_err());
        assert!(validate_capability("shell:exec").is_err());
        assert!(validate_plugin_id("../escape").is_err());
        assert!(validate_plugin_id("valid.plugin-1").is_ok());
    }
}
