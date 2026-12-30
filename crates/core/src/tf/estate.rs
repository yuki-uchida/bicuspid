//! Every resource in the one it sits in, before and after a plan in one
//! picture.

use std::collections::BTreeMap;

use crate::assess::Finding;

use super::{Area, Change, PlannedAction, Resource, parent};

/// A resource with everything that sits in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Site {
    pub resource: Resource,
    /// What the plan does to it.
    pub change: Option<Change>,
    pub parts: Vec<Self>,
}

impl Site {
    /// Itself and everything in it.
    pub fn all(&self) -> Vec<&Self> {
        std::iter::once(self)
            .chain(self.parts.iter().flat_map(Self::all))
            .collect()
    }

    /// Whether a finding rests on this resource. Its evidence begins with the
    /// address of what it is about.
    pub fn is_in(&self, finding: &Finding) -> bool {
        finding.evidence.iter().any(|line| {
            line.strip_prefix(self.resource.address.as_str())
                .is_some_and(|rest| {
                    !rest.starts_with(|c: char| {
                        c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '[')
                    })
                })
        })
    }

    pub fn is_touched(&self) -> bool {
        self.all().iter().any(|site| site.change.is_some())
    }
}

/// The resources that sit in no other, each with what is in it.
pub fn estate(resources: &[Resource], changes: &[Change]) -> Vec<Site> {
    let mut changes: BTreeMap<&str, &Change> = changes
        .iter()
        .map(|change| (change.address.as_str(), change))
        .collect();
    let known = |address: &str| resources.iter().any(|known| known.address == address);
    let coming = changes
        .values()
        .filter(|change| !known(&change.address))
        .map(|change| Resource {
            address: change.address.clone(),
            kind: change.kind.clone(),
            values: if change.action == PlannedAction::Delete {
                change.before.clone()
            } else {
                change.after.clone()
            },
        });
    let all: Vec<Resource> = resources.iter().cloned().chain(coming).collect();
    let mut inside: BTreeMap<Option<&str>, Vec<&Resource>> = BTreeMap::new();
    for resource in &all {
        let within = parent(resource, &all).map(|parent| parent.address.as_str());
        inside.entry(within).or_default().push(resource);
    }
    build(None, &mut inside, &mut changes)
}

fn build<'a>(
    within: Option<&'a str>,
    inside: &mut BTreeMap<Option<&'a str>, Vec<&'a Resource>>,
    changes: &mut BTreeMap<&str, &Change>,
) -> Vec<Site> {
    let mut here = inside.remove(&within).unwrap_or_default();
    here.sort_by_key(|resource| (Area::of(&resource.kind), &resource.kind, &resource.address));
    here.into_iter()
        .map(|resource| Site {
            resource: resource.clone(),
            change: changes.remove(resource.address.as_str()).cloned(),
            parts: build(Some(&resource.address), inside, changes),
        })
        .collect()
}

impl Resource {
    /// What it is called in Google Cloud.
    pub fn kind_label(&self) -> String {
        match self.kind.as_str() {
            "google_compute_network" => "VPC",
            "google_compute_subnetwork" => "サブネット",
            "google_compute_firewall" => "ファイアウォール",
            "google_compute_router" => "Cloud Router",
            "google_compute_router_nat" => "Cloud NAT",
            "google_compute_address" | "google_compute_global_address" => "固定 IP",
            "google_compute_instance" => "VM",
            "google_container_cluster" => "GKE クラスタ",
            "google_container_node_pool" => "ノードプール",
            "google_cloud_run_v2_service" | "google_cloud_run_service" => "Cloud Run",
            "google_cloud_run_v2_job" => "Cloud Run ジョブ",
            "google_sql_database_instance" => "Cloud SQL",
            "google_sql_database" => "データベース",
            "google_sql_user" => "DB ユーザー",
            "google_bigquery_dataset" => "BigQuery データセット",
            "google_bigquery_table" => "テーブル",
            "google_storage_bucket" => "バケット",
            "google_service_account" => "サービスアカウント",
            "google_secret_manager_secret" => "シークレット",
            "google_dns_managed_zone" => "DNS ゾーン",
            "google_dns_record_set" => "DNS レコード",
            "helm_release" => "Helm リリース",
            kind if kind.contains("_iam_") => "権限",
            kind => return kind.trim_start_matches("google_").replace('_', " "),
        }
        .to_owned()
    }

    /// The nodes of a pool in each of its zones, and how many zones it is in
    /// when it says so.
    pub fn nodes(&self) -> Option<(u64, Option<usize>)> {
        let each = self.values["node_count"].as_u64()?;
        let zones = self.values["node_locations"].as_array().map(Vec::len);
        Some((each, zones.filter(|zones| *zones > 0)))
    }
}
