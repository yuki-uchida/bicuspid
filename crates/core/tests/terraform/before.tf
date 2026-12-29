# The infrastructure a moq-wasm release runs on. scripts/terraform-fixtures.sh
# plans the way from here to after.tf with the real Google provider, offline.
resource "google_compute_network" "moq" {
  name                    = "moq"
  auto_create_subnetworks = false
}

resource "google_compute_subnetwork" "relay" {
  name          = "relay"
  region        = "asia-northeast1"
  network       = google_compute_network.moq.id
  ip_cidr_range = "10.0.0.0/20"
}

resource "google_compute_firewall" "relay" {
  name          = "relay-quic"
  network       = google_compute_network.moq.name
  source_ranges = ["10.0.0.0/8"]
  allow {
    protocol = "udp"
    ports    = ["443"]
  }
}

resource "google_container_cluster" "moq" {
  name                     = "moq"
  location                 = "asia-northeast1"
  network                  = google_compute_network.moq.id
  subnetwork               = google_compute_subnetwork.relay.id
  initial_node_count       = 1
  remove_default_node_pool = true
}

resource "google_container_node_pool" "relay" {
  name       = "relay-pool"
  cluster    = google_container_cluster.moq.id
  node_count = 4
  node_config {
    machine_type = "e2-standard-4"
    spot         = false
  }
}

resource "google_container_node_pool" "service" {
  name       = "service-pool"
  cluster    = google_container_cluster.moq.id
  node_count = 2
  node_config {
    machine_type = "e2-standard-2"
    spot         = false
  }
}

resource "google_sql_database_instance" "app" {
  name             = "moq-app"
  region           = "asia-northeast1"
  database_version = "POSTGRES_17"
  settings {
    tier = "db-custom-2-7680"
  }
}

resource "google_sql_user" "app" {
  name     = "app"
  instance = google_sql_database_instance.app.name
  password = var.db_password
}

resource "google_compute_instance" "bastion" {
  name         = "bastion"
  zone         = "asia-northeast1-a"
  machine_type = "e2-small"
  boot_disk {
    initialize_params { image = "debian-cloud/debian-13" }
  }
  network_interface { subnetwork = google_compute_subnetwork.relay.id }
}

resource "google_bigquery_dataset" "stats" {
  dataset_id = "relay_stats"
  location   = "asia-northeast1"
}

resource "google_bigquery_table" "sessions" {
  dataset_id          = google_bigquery_dataset.stats.dataset_id
  table_id            = "sessions"
  deletion_protection = true
  schema              = jsonencode([{ name = "relay_id", type = "STRING", mode = "REQUIRED" }, { name = "count", type = "INTEGER", mode = "NULLABLE" }])
}

resource "google_cloud_run_v2_service" "console" {
  name     = "console"
  location = "asia-northeast1"
  ingress  = "INGRESS_TRAFFIC_INTERNAL_LOAD_BALANCER"
  template {
    containers {
      image = "asia-northeast1-docker.pkg.dev/example/moq/console:1"
      env {
        name  = "CONSOLE_API_TOKEN"
        value = "hunter2"
      }
    }
  }
}

resource "google_storage_bucket" "recordings" {
  name          = "example-recordings"
  location      = "ASIA-NORTHEAST1"
  force_destroy = true
}

resource "google_compute_address" "relay_next" {
  name   = "relay-next-0"
  region = "asia-northeast1"
}
