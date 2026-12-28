//! The worker that reads a private copy of the project in this process.

use super::*;

/// A worker that can only read a bounded local snapshot through the existing gate and file tools.
pub struct LocalWorker {
    pub(super) info: WorkerInfo,
    root: PathBuf,
    guard: Arc<GuardedSet>,
    gate: Gate,
    verified_hashes: Arc<HashMap<String, [u8; 32]>>,
}

impl LocalWorker {
    pub fn attach(
        name: &str,
        root: &Path,
        home: &Path,
        dirs: Option<&Dirs>,
    ) -> Result<Self, WorkerError> {
        if !name_ok(name) {
            return Err(WorkerError::Invalid("invalid worker name"));
        }
        let root = root
            .canonicalize()
            .map_err(|_| WorkerError::Snapshot("cannot open snapshot".into()))?;
        if !root.is_dir() {
            return Err(WorkerError::Snapshot("snapshot is not a directory".into()));
        }
        // Workers only read. Their gate stays in the `free` mode it has always used, whatever
        // the settings default is, so a read behaves the same as before the default changed.
        let settings = GateSettings {
            mode: GateMode::Free,
            ..GateSettings::default()
        };
        let guard_dirs = GuardDirs {
            home: crate::guard_forms(home, &root),
            roots: crate::guard_forms(&root, &root),
            config: dirs
                .map(|d| crate::guard_forms(&d.config, &root))
                .unwrap_or_default(),
            data: dirs
                .map(|d| crate::guard_data_forms(d, &root))
                .unwrap_or_default(),
        };
        let guard = Arc::new(
            GuardedSet::new(&settings, &guard_dirs, true)
                .map_err(|_| WorkerError::Invalid("cannot build worker path policy"))?,
        );
        let env = dirs.map_or_else(
            || GateEnv::new(vec![root.clone()], home),
            |dirs| GateEnv::from_dirs(vec![root.clone()], dirs),
        );
        let gate = Gate::new(&settings, env)
            .map_err(|_| WorkerError::Invalid("cannot build worker gate"))?;
        let (snapshot_id, verified_hashes) = fingerprint(&root, &guard, None)?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| WorkerError::Random)?;
        let info = WorkerInfo {
            name: name.into(),
            instance_id: hex::encode(random),
            snapshot_id,
            capabilities: vec![
                Capability::ListFiles,
                Capability::ReadFile,
                Capability::SearchCode,
                Capability::FindFiles,
                Capability::FindFilesFuzzy,
            ],
            max_parallel: 2,
            kind: "local_snapshot".into(),
        };
        Ok(Self {
            info,
            root,
            guard,
            gate,
            verified_hashes: Arc::new(verified_hashes),
        })
    }
}

#[async_trait]
impl Worker for LocalWorker {
    fn info(&self) -> WorkerInfo {
        self.info.clone()
    }

    async fn call(&self, id: &str, target: &Target, operation: Operation) -> WorkerReply {
        if target.name != self.info.name
            || target.instance_id.as_deref() != Some(self.info.instance_id.as_str())
            || target.snapshot_id.as_deref() != Some(self.info.snapshot_id.as_str())
        {
            return WorkerReply::NotDispatched("worker_identity_mismatch");
        }
        if !self.info.capabilities.contains(&operation.capability()) {
            return WorkerReply::NotDispatched("capability_denied");
        }
        if !id_ok(id)
            || !operation.valid()
            || restricted_path(Path::new(operation.path()))
            || serde_json::to_value(&operation)
                .ok()
                .is_none_or(|value| crate::require_clean(&value).is_err())
        {
            return WorkerReply::NotDispatched("path_or_operation_denied");
        }
        let call = operation.tool_call(id);
        let Some(spec) = recode_tools::specs()
            .into_iter()
            .find(|spec| spec.name == call.name)
        else {
            return WorkerReply::NotDispatched("capability_unavailable");
        };
        if spec.effect != recode_core::Effect::ReadOnly {
            return WorkerReply::NotDispatched("capability_not_read_only");
        }
        let prepared = match recode_tools::prepare(&call, &self.root) {
            Ok(prepared) => prepared,
            Err(_) if recode_tools::check_in_place(&self.root).is_err() => {
                return WorkerReply::NotDispatched("snapshot_unavailable");
            }
            Err(_) => return WorkerReply::NotDispatched("invalid_path_or_input"),
        };
        let facts = prepared.facts();
        if !facts.writes.is_empty() || facts.command.is_some() {
            return WorkerReply::NotDispatched("capability_not_read_only");
        }
        for path in &facts.reads {
            let relative = match path.strip_prefix(&self.root) {
                Ok(path) => path,
                Err(_) => return WorkerReply::NotDispatched("path_denied"),
            };
            if restricted_path(relative)
                || self
                    .guard
                    .check(&recode_gate::paths::normalize(path, &self.root))
                    .is_some()
            {
                return WorkerReply::NotDispatched("path_denied");
            }
        }
        let verdict = self
            .gate
            .check(
                GateRequest::new(&call, &spec, &facts)
                    .cwd(&self.root)
                    .can_ask(false),
            )
            .await;
        if !matches!(verdict.decision, Decision::Allow) {
            return WorkerReply::NotDispatched("policy_denied");
        }
        let root = self.root.clone();
        let guard = self.guard.clone();
        let expected = self.info.snapshot_id.clone();
        let verified_hashes = self.verified_hashes.clone();
        let execution = tokio::task::spawn_blocking(move || {
            match fingerprint(&root, &guard, Some(&verified_hashes)) {
                Ok((id, _)) if id == expected => {}
                Ok(_) => return WorkerReply::NotDispatched("snapshot_changed"),
                Err(_) => return WorkerReply::NotDispatched("snapshot_unavailable"),
            }
            let read_guard = guard.clone();
            let read_root = root.clone();
            let normalizer = recode_gate::paths::PathNormalizer::new(&read_root);
            let options = recode_tools::ExecutionOptions {
                read_allowed: Some(Arc::new(move |path| {
                    path.strip_prefix(&read_root)
                        .ok()
                        .is_some_and(|relative| !restricted_path(relative))
                        && read_guard.check(&normalizer.normalize(path)).is_none()
                })),
                ..recode_tools::ExecutionOptions::default()
            };
            let output = prepared.run_with(&root, &options);
            if !matches!(fingerprint(&root, &guard, Some(&verified_hashes)), Ok((id, _)) if id == expected) {
                return WorkerReply::Failed {
                    code: "snapshot_changed_during_call",
                    output: None,
                };
            }
            if output.is_error {
                WorkerReply::Failed {
                    code: "tool_failed",
                    output: Some(output.text()),
                }
            } else {
                WorkerReply::Completed(output.text())
            }
        })
        .await;
        execution.unwrap_or(WorkerReply::OutcomeUnknown("local_worker_stopped"))
    }
}
