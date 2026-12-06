//! Durable filesystem registries for delegated base manifests and prepared delegations.

use super::DurablePreparedDelegation;
use crate::run_log::{BaseManifest, ManifestId};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(super) struct BaseManifestRegistry {
    root: PathBuf,
}

impl BaseManifestRegistry {
    pub(super) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub(super) fn register(
        &self,
        manifest_id: &ManifestId,
        manifest: &BaseManifest,
    ) -> Result<(), ManifestRegistryError> {
        ensure_private_directory(&self.root)?;
        let destination = self.path(manifest_id);
        if destination.exists() {
            let existing = self.load(manifest_id)?;
            return if &existing == manifest {
                Ok(())
            } else {
                Err(ManifestRegistryError::Conflict(manifest_id.clone()))
            };
        }
        let bytes = serde_json::to_vec(manifest)
            .map_err(|error| ManifestRegistryError::Serialization(error.to_string()))?;
        let temporary = self.root.join(format!(
            ".{}.{}.tmp",
            encoded_manifest_component(manifest_id),
            std::process::id()
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(ManifestRegistryError::Io)?;
        let result = (|| {
            file.write_all(&bytes)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, &destination)?;
            let directory = OpenOptions::new().read(true).open(&self.root)?;
            directory.sync_all()?;
            Ok::<_, std::io::Error>(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result.map_err(ManifestRegistryError::Io)
    }

    pub(super) fn load(
        &self,
        manifest_id: &ManifestId,
    ) -> Result<BaseManifest, ManifestRegistryError> {
        let bytes = fs::read(self.path(manifest_id)).map_err(ManifestRegistryError::Io)?;
        serde_json::from_slice(&bytes)
            .map_err(|error| ManifestRegistryError::Serialization(error.to_string()))
    }

    fn path(&self, manifest_id: &ManifestId) -> PathBuf {
        self.root
            .join(format!("{}.json", encoded_manifest_component(manifest_id)))
    }
}

#[derive(Clone)]
pub(super) struct PreparedDelegationRegistry {
    root: PathBuf,
}

impl PreparedDelegationRegistry {
    pub(super) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub(super) fn register(
        &self,
        manifest_id: &ManifestId,
        prepared: &DurablePreparedDelegation,
    ) -> Result<(), DelegationRegistryError> {
        ensure_private_directory(&self.root).map_err(DelegationRegistryError::Manifest)?;
        let destination = self.path(manifest_id);
        if destination.exists() {
            let existing = self.load(manifest_id)?;
            return if &existing == prepared {
                Ok(())
            } else {
                Err(DelegationRegistryError::Conflict(manifest_id.clone()))
            };
        }
        let bytes = serde_json::to_vec(prepared)
            .map_err(|error| DelegationRegistryError::Serialization(error.to_string()))?;
        let temporary = self.root.join(format!(
            ".{}.{}.tmp",
            encoded_manifest_component(manifest_id),
            std::process::id()
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(DelegationRegistryError::Io)?;
        let result = (|| {
            file.write_all(&bytes)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, &destination)?;
            let directory = OpenOptions::new().read(true).open(&self.root)?;
            directory.sync_all()?;
            Ok::<_, std::io::Error>(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result.map_err(DelegationRegistryError::Io)
    }

    pub(super) fn load(
        &self,
        manifest_id: &ManifestId,
    ) -> Result<DurablePreparedDelegation, DelegationRegistryError> {
        let bytes = fs::read(self.path(manifest_id)).map_err(DelegationRegistryError::Io)?;
        serde_json::from_slice(&bytes)
            .map_err(|error| DelegationRegistryError::Serialization(error.to_string()))
    }

    fn path(&self, manifest_id: &ManifestId) -> PathBuf {
        self.root
            .join(format!("{}.json", encoded_manifest_component(manifest_id)))
    }
}

fn encoded_manifest_component(manifest_id: &ManifestId) -> String {
    let mut encoded = String::with_capacity(manifest_id.as_str().len() * 2);
    for byte in manifest_id.as_str().as_bytes() {
        use std::fmt::Write;
        let _ = write!(encoded, "{byte:02x}");
    }
    encoded
}

fn ensure_private_directory(path: &Path) -> Result<(), ManifestRegistryError> {
    fs::create_dir_all(path).map_err(ManifestRegistryError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(ManifestRegistryError::Io)?;
    }
    Ok(())
}

#[derive(Debug)]
pub(super) enum ManifestRegistryError {
    Io(std::io::Error),
    Serialization(String),
    Conflict(ManifestId),
}

impl std::fmt::Display for ManifestRegistryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "manifest registry I/O: {error}"),
            Self::Serialization(error) => write!(formatter, "manifest registry JSON: {error}"),
            Self::Conflict(id) => write!(
                formatter,
                "manifest {id} was already registered differently"
            ),
        }
    }
}

impl std::error::Error for ManifestRegistryError {}

#[derive(Debug)]
pub(super) enum DelegationRegistryError {
    Io(std::io::Error),
    Serialization(String),
    Conflict(ManifestId),
    Manifest(ManifestRegistryError),
}

impl std::fmt::Display for DelegationRegistryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "delegation registry I/O: {error}"),
            Self::Serialization(error) => write!(formatter, "delegation registry JSON: {error}"),
            Self::Conflict(id) => write!(
                formatter,
                "prepared delegation for manifest {id} was already registered differently"
            ),
            Self::Manifest(error) => write!(formatter, "delegation registry directory: {error}"),
        }
    }
}

impl std::error::Error for DelegationRegistryError {}
