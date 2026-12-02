//! Data-driven source discovery.
//!
//! Rules are plain JSON: identifiers, scopes, candidate roots, structural
//! signatures and a verification marker. They contain no scripts and no
//! arbitrary code, so a rule file can be audited and shipped as data.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::model::{Confidence, DiscoveredSource, SourceKind};
use crate::platform::Platform;

/// Bump when the rule file format changes incompatibly.
pub const RULE_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleSet {
    pub schema: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub updated_for: String,
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub rule_id: String,
    pub rule_version: u32,
    pub label: String,
    pub kind: String,
    #[serde(default)]
    pub app_ids: Vec<String>,
    #[serde(default)]
    pub requires_apps: Vec<String>,
    pub confidence: Confidence,
    pub root: RootSpec,
    /// Directory levels between the root and the per-account folder.
    #[serde(default)]
    pub account_levels: u32,
    /// Suffix appended below each account folder that holds readable files.
    #[serde(default)]
    pub attach_subdirs: Vec<String>,
    #[serde(default)]
    pub allowed_exts: Vec<String>,
    #[serde(default)]
    pub signature: Signature,
    #[serde(default)]
    pub max_depth: Option<u32>,
    #[serde(default)]
    pub verification: Verification,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum RootSpec {
    KnownFolder {
        id: String,
        #[serde(default)]
        subdirs: Vec<String>,
    },
    Absolute {
        path: String,
        #[serde(default)]
        subdirs: Vec<String>,
    },
    DriveProbe {
        #[serde(default)]
        names: Vec<String>,
        #[serde(default = "default_probe_depth")]
        max_depth: u32,
    },
}

fn default_probe_depth() -> u32 {
    1
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Signature {
    /// Every one of these relative directories must exist.
    #[serde(default)]
    pub require_dirs: Vec<String>,
    /// At least one of these relative directories must exist.
    #[serde(default)]
    pub require_any_dirs: Vec<String>,
    /// At least one file matching one of these relative names must exist.
    #[serde(default)]
    pub require_files: Vec<String>,
}

impl Signature {
    pub fn is_empty(&self) -> bool {
        self.require_dirs.is_empty()
            && self.require_any_dirs.is_empty()
            && self.require_files.is_empty()
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Verification {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub verified_on: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleStatus {
    /// At least one source root matched.
    Matched,
    /// The client is not installed on this machine.
    AppAbsent,
    /// Candidate directories do not exist.
    PathMissing,
    /// A directory exists but does not carry the rule's structure.
    SignatureMismatch,
    /// The directory exists but the user cannot read it.
    Unreadable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleReport {
    pub rule_id: String,
    pub label: String,
    pub status: RuleStatus,
    pub detail: String,
    pub candidates: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryOutcome {
    pub sources: Vec<DiscoveredSource>,
    pub reports: Vec<RuleReport>,
}

fn kind_of(rule: &Rule) -> SourceKind {
    match rule.kind.as_str() {
        "known_folder" => SourceKind::KnownFolder,
        "migration_candidate" => SourceKind::MigrationCandidate,
        "manual" => SourceKind::Manual,
        _ => {
            if rule.app_ids.is_empty() && rule.account_levels == 0 {
                SourceKind::KnownFolder
            } else {
                SourceKind::AppRule
            }
        }
    }
}

fn resolve_bases(
    rule: &Rule,
    known: &HashMap<String, PathBuf>,
    platform: &dyn Platform,
) -> Vec<(PathBuf, String)> {
    let mut bases = Vec::new();
    match &rule.root {
        RootSpec::KnownFolder { id, subdirs } => {
            if let Some(base) = known.get(id) {
                let mut path = base.clone();
                for sub in subdirs {
                    path.push(sub);
                }
                bases.push((path, format!("known_folder:{id}")));
            }
        }
        RootSpec::Absolute { path, subdirs } => {
            let mut path = PathBuf::from(path);
            for sub in subdirs {
                path.push(sub);
            }
            bases.push((path, "absolute".to_string()));
        }
        RootSpec::DriveProbe { names, max_depth } => {
            for drive in platform.drives() {
                let drive_root = PathBuf::from(&drive);
                for name in names {
                    let candidate = drive_root.join(name);
                    if platform.is_readable_dir(&candidate) {
                        bases.push((candidate.clone(), format!("drive_probe:{drive}")));
                    }
                    if *max_depth > 1 {
                        if let Ok(entries) = std::fs::read_dir(&drive_root) {
                            for entry in entries.flatten() {
                                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                                    let nested = entry.path().join(name);
                                    if platform.is_readable_dir(&nested) {
                                        bases.push((
                                            nested,
                                            format!("drive_probe_depth2:{}", drive_root.display()),
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    bases
}

fn child_dirs(base: &Path, limit: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(base) else {
        return out;
    };
    for entry in entries.flatten() {
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            let name = entry.file_name().to_string_lossy().to_string();
            // Hidden/system account folders are noise.
            if name.starts_with('.') || name.starts_with('$') {
                continue;
            }
            out.push(entry.path());
            if out.len() >= limit {
                break;
            }
        }
    }
    out.sort();
    out
}

pub fn signature_matches(platform: &dyn Platform, base: &Path, signature: &Signature) -> bool {
    if signature.is_empty() {
        return true;
    }
    for dir in &signature.require_dirs {
        if !platform.is_readable_dir(&base.join(dir)) {
            return false;
        }
    }
    if !signature.require_any_dirs.is_empty()
        && !signature
            .require_any_dirs
            .iter()
            .any(|dir| platform.is_readable_dir(&base.join(dir)))
    {
        return false;
    }
    if !signature.require_files.is_empty()
        && !signature
            .require_files
            .iter()
            .any(|file| base.join(file).is_file())
    {
        return false;
    }
    true
}

fn account_label(path: &Path) -> String {
    path.file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Evaluate every rule against the current machine.
/// One whole-volume source per readable fixed drive.
///
/// This is the default for a fresh install: the user asked for a whole-computer
/// index, so every fixed drive is registered with the document/image allowlist
/// and image OCR off. Individual drives can still be disabled from the UI, and
/// `Settings::auto_scan_drives` turns the automatic registration off entirely.
pub fn auto_drive_sources(platform: &dyn Platform) -> Vec<DiscoveredSource> {
    let mut out = Vec::new();
    for drive in platform.drives() {
        let root = std::path::PathBuf::from(&drive);
        if !platform.is_readable_dir(&root) {
            continue;
        }
        let label = format!("整盘 {}", drive.trim_end_matches(['\\', '/']));
        out.push(
            DiscoveredSource::new("windows.volume", 1, label, SourceKind::Volume, root)
                .verified()
                .with_evidence("auto_drive_scan")
                .volume(false),
        );
    }
    out
}

pub fn discover(platform: &dyn Platform, rules: &RuleSet) -> DiscoveryOutcome {
    let known: HashMap<String, PathBuf> = platform
        .known_folders()
        .into_iter()
        .map(|folder| (folder.id, folder.path))
        .collect();
    let installed: Vec<String> = platform
        .installed_apps()
        .into_iter()
        .map(|app| app.id)
        .collect();

    let mut outcome = DiscoveryOutcome::default();
    let mut seen: BTreeMap<String, DiscoveredSource> = BTreeMap::new();

    for rule in &rules.rules {
        if !rule.requires_apps.is_empty()
            && !rule
                .requires_apps
                .iter()
                .any(|app| installed.iter().any(|found| found == app))
        {
            outcome.reports.push(RuleReport {
                rule_id: rule.rule_id.clone(),
                label: rule.label.clone(),
                status: RuleStatus::AppAbsent,
                detail: format!(
                    "客户端未安装或不在此版本检测范围：{}",
                    rule.requires_apps.join(", ")
                ),
                candidates: Vec::new(),
            });
            continue;
        }

        let bases = resolve_bases(rule, &known, platform);
        if bases.is_empty() {
            outcome.reports.push(RuleReport {
                rule_id: rule.rule_id.clone(),
                label: rule.label.clone(),
                status: RuleStatus::PathMissing,
                detail: "候选根目录不存在".to_string(),
                candidates: Vec::new(),
            });
            continue;
        }

        let mut matched_any = false;
        let mut candidates: Vec<String> = Vec::new();
        let mut mismatch = false;
        let mut unreadable = false;

        for (base, evidence) in bases {
            if !platform.path_exists(&base) {
                candidates.push(base.display().to_string());
                continue;
            }
            if !platform.is_readable_dir(&base) {
                unreadable = true;
                candidates.push(base.display().to_string());
                continue;
            }

            let accounts: Vec<PathBuf> = if rule.account_levels > 0 {
                child_dirs(&base, 200)
            } else {
                vec![base.clone()]
            };

            for account_root in accounts {
                let account_name = account_label(&account_root);
                if !signature_matches(platform, &account_root, &rule.signature) {
                    mismatch = true;
                    candidates.push(format!("{}（未通过结构校验）", account_root.display()));
                    continue;
                }
                let mut target = account_root.clone();
                for sub in &rule.attach_subdirs {
                    target.push(sub);
                }
                if !platform.is_readable_dir(&target) {
                    candidates.push(format!("{}（可读附件目录缺失）", target.display()));
                    continue;
                }

                let label = if rule.account_levels > 0 && !account_name.is_empty() {
                    format!("{} · {}", rule.label, account_name)
                } else {
                    rule.label.clone()
                };
                let mut source = DiscoveredSource::new(
                    rule.rule_id.clone(),
                    rule.rule_version,
                    label,
                    kind_of(rule),
                    target.clone(),
                )
                .with_display_path(target.display().to_string())
                .with_evidence(evidence.clone());
                for app in &rule.app_ids {
                    source = source.with_app(app.clone());
                }
                if !rule.signature.is_empty() {
                    source = source.with_evidence("directory_signature");
                }
                if rule.verification.status == "verified" {
                    source = source.verified();
                } else {
                    source = source.candidate();
                    source = source.with_evidence(format!(
                        "未实机验证：{}",
                        if rule.verification.note.is_empty() {
                            "规则来自规划书路径矩阵"
                        } else {
                            &rule.verification.note
                        }
                    ));
                }
                matched_any = true;

                let key = crate::paths::path_key(&target);
                match seen.get(&key) {
                    Some(existing)
                        if existing.confidence == Confidence::Verified
                            && source.confidence == Confidence::Candidate => {}
                    _ => {
                        seen.insert(key, source);
                    }
                }
            }
        }

        let status = if matched_any {
            RuleStatus::Matched
        } else if unreadable {
            RuleStatus::Unreadable
        } else if mismatch {
            RuleStatus::SignatureMismatch
        } else {
            RuleStatus::PathMissing
        };
        outcome.reports.push(RuleReport {
            rule_id: rule.rule_id.clone(),
            label: rule.label.clone(),
            status,
            detail: match status {
                RuleStatus::Matched => format!("命中 {} 个来源", candidates.len()),
                RuleStatus::Unreadable => "目录存在但当前用户不可读".to_string(),
                RuleStatus::SignatureMismatch => "目录结构与规则签名不符".to_string(),
                RuleStatus::PathMissing => "候选目录不存在".to_string(),
                RuleStatus::AppAbsent => "客户端未检测到".to_string(),
            },
            candidates,
        });
    }

    outcome.sources = seen.into_values().collect();
    outcome.sources.sort_by(|left, right| {
        left.display_path
            .to_lowercase()
            .cmp(&right.display_path.to_lowercase())
    });
    outcome
}

/// Load a rule file and validate its schema.
pub fn load_rules(json: &str) -> Result<RuleSet> {
    let rules: RuleSet = serde_json::from_str(json).map_err(|error| {
        CoreError::invalid("source rule file is not valid JSON").with_detail(error.to_string())
    })?;
    if rules.schema != RULE_SCHEMA {
        return Err(CoreError::invalid(format!(
            "unsupported rule schema {} (expected {RULE_SCHEMA})",
            rules.schema
        )));
    }
    for rule in &rules.rules {
        if rule.rule_id.trim().is_empty() {
            return Err(CoreError::invalid("rule is missing ruleId"));
        }
    }
    Ok(rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::StdFsPlatform;

    fn wechat_tree(root: &Path) {
        let account = root
            .join("Documents")
            .join("xwechat_files")
            .join("wxid_abc");
        std::fs::create_dir_all(account.join("msg").join("file")).expect("tree");
        std::fs::write(account.join("msg").join("file").join("报价单.xlsx"), b"x").expect("file");
    }

    fn rules() -> RuleSet {
        load_rules(
            r#"{
              "schema": 1,
              "rules": [
                {
                  "ruleId": "windows.documents",
                  "ruleVersion": 1,
                  "label": "文档",
                  "kind": "known_folder",
                  "confidence": "verified",
                  "root": { "type": "known_folder", "id": "Documents" },
                  "verification": { "status": "verified", "note": "系统 API" }
                },
                {
                  "ruleId": "wechat.4x",
                  "ruleVersion": 1,
                  "label": "微信 4.x 文件",
                  "kind": "app_rule",
                  "appIds": ["wechat"],
                  "requiresApps": ["wechat"],
                  "confidence": "candidate",
                  "root": { "type": "known_folder", "id": "Documents", "subdirs": ["xwechat_files"] },
                  "accountLevels": 1,
                  "attachSubdirs": ["msg", "file"],
                  "signature": { "requireDirs": ["msg"] },
                  "verification": { "status": "candidate", "note": "合成夹具" }
                }
              ]
            }"#,
        )
        .expect("rules")
    }

    #[test]
    fn finds_known_folder_and_account_subdir() {
        let dir = tempfile::tempdir().expect("tempdir");
        wechat_tree(dir.path());
        let platform = StdFsPlatform::default()
            .with_known_folder("Documents", "文档", dir.path().join("Documents"))
            .with_app("wechat", "微信");
        let outcome = discover(&platform, &rules());
        let paths: Vec<String> = outcome
            .sources
            .iter()
            .map(|source| source.root.display().to_string())
            .collect();
        assert!(paths.iter().any(
            |path| path.ends_with("wxid_abc\\msg\\file") || path.ends_with("wxid_abc/msg/file")
        ));
        assert!(outcome
            .sources
            .iter()
            .any(|source| source.label.contains("微信 4.x")
                && source.app_ids.contains(&"wechat".to_string())));
    }

    #[test]
    fn missing_client_is_reported_not_guessed() {
        let dir = tempfile::tempdir().expect("tempdir");
        wechat_tree(dir.path());
        let platform = StdFsPlatform::default().with_known_folder(
            "Documents",
            "文档",
            dir.path().join("Documents"),
        );
        let outcome = discover(&platform, &rules());
        assert!(outcome
            .reports
            .iter()
            .any(|report| report.rule_id == "wechat.4x" && report.status == RuleStatus::AppAbsent));
        assert!(!outcome
            .sources
            .iter()
            .any(|source| source.rule_id == "wechat.4x"));
    }

    #[test]
    fn wrong_structure_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let account = dir
            .path()
            .join("Documents")
            .join("xwechat_files")
            .join("wxid_abc");
        std::fs::create_dir_all(account.join("random")).expect("tree");
        let platform = StdFsPlatform::default()
            .with_known_folder("Documents", "文档", dir.path().join("Documents"))
            .with_app("wechat", "微信");
        let outcome = discover(&platform, &rules());
        assert!(outcome
            .reports
            .iter()
            .any(|report| report.rule_id == "wechat.4x"
                && report.status == RuleStatus::SignatureMismatch));
    }

    #[test]
    fn candidate_rules_are_marked_candidate() {
        let dir = tempfile::tempdir().expect("tempdir");
        wechat_tree(dir.path());
        let platform = StdFsPlatform::default()
            .with_known_folder("Documents", "文档", dir.path().join("Documents"))
            .with_app("wechat", "微信");
        let outcome = discover(&platform, &rules());
        let wechat = outcome
            .sources
            .iter()
            .find(|source| source.rule_id == "wechat.4x")
            .expect("wechat source");
        assert_eq!(wechat.confidence, Confidence::Candidate);
        assert!(wechat
            .evidence
            .iter()
            .any(|item| item.starts_with("未实机验证")));
    }

    #[test]
    fn rejects_unknown_rule_schema() {
        assert!(load_rules(r#"{"schema": 99, "rules": []}"#).is_err());
        assert!(load_rules("not json").is_err());
    }
}
