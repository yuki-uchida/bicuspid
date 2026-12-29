# before.tf with one change of every kind Cutover explains.
resource "google_compute_network" "moq" {
  name                    = "moq"
  auto_create_subnetworks = false
}

resource "google_compute_subnetwork" "relay" {
  name          = "relay"
  region        = "asia-northeast1"
  network       = google_compute_network.moq.id
  ip_cidr_range = "10.0.0.0/18"
}

resource "google_compute_firewall" "relay" {
  name          = "relay-quic"
  network       = google_compute_network.moq.name
  source_ranges = ["0.0.0.0/0"]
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
    machine_type = "n2-standard-4"
    spot         = false
  }
}

resource "google_container_node_pool" "service" {
  name       = "service-pool"
  cluster    = google_container_cluster.moq.id
  node_count = 2
  node_config {
    machine_type = "e2-standard-2"
    spot         = true
  }
}

resource "google_sql_database_instance" "app" {
  name             = "moq-app"
  region           = "asia-northeast1"
  database_version = "POSTGRES_17"
  settings {
    tier = "db-custom-4-15360"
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
  machine_type = "e2-medium"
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
  schema              = jsonencode([{ name = "relay_id", type = "STRING", mode = "REQUIRED" }, { name = "count", type = "STRING", mode = "NULLABLE" }])
}

resource "google_cloud_run_v2_service" "console" {
  name     = "console"
  location = "asia-northeast1"
  ingress  = "INGRESS_TRAFFIC_ALL"
  template {
    containers {
      image = "asia-northeast1-docker.pkg.dev/example/moq/console:2"
      env {
        name  = "CONSOLE_API_TOKEN"
        value = "hunter3"
      }
    }
  }
}

resource "google_compute_address" "relay_next" {
  name   = "relay-next-0"
  region = "asia-northeast1"
}

resource "google_compute_address" "relay_next_1" {
  name   = "relay-next-1"
  region = "asia-northeast1"
}

resource "google_cloud_run_v2_service_iam_member" "console_public" {
  name     = google_cloud_run_v2_service.console.name
  location = "asia-northeast1"
  role     = "roles/run.invoker"
  member   = "allUsers"
}
