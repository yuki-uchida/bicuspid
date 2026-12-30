<img src="packaging/social-preview.png" width="640" alt="Bicuspid: See what a deploy will change, then follow it as you apply it.">

# Bicuspid

[日本語](README.ja.md)

Bicuspid is a desktop app that helps you understand a deploy while you carry it out. One picture shows what runs now, what a change will do, and what happens while you apply it. Bicuspid covers Kubernetes releases that you install with Helm, and Google Cloud resources that you build with Terraform.

The app and the documents under `docs/` are in Japanese.

![The change screen: the traffic of a release moves from blue to green](docs/images/change.png)

Bicuspid never writes to your cluster or to Google Cloud. At the end of a review it gives you a command, and you run that command in your own terminal.

- **現状 (Now)** shows where connections enter, which Pods receive them, and what those Pods call. From the Terraform state, it draws GKE, Cloud SQL, Compute Engine, BigQuery, and Cloud Run inside their VPCs and subnets.
- **変更 (Change)** takes you from "now" to "settled" in four scenes. Only the parts that change have color. If there is a reason to stop, the picture marks the place, and the app explains the evidence and the fix.
- **ライブ (Live)** follows the Pods and the connections while you apply the change, and saves what it sees as a recording.

The video below replays a recording of a sample shop that switches from blue to green. It visits the three screens in order (43 seconds, no sound).

https://github.com/user-attachments/assets/3414ed7e-7d4f-4e62-8b22-3497b0d75538

A release of ordinary size fits on one screen. The flow of connections is at the top. The zones and nodes that run the Pods are at the bottom. [How to read the picture](docs/pictures.md) explains every symbol.

## Install

Bicuspid runs on macOS 13 or later. It needs `kubectl` and `helm`. To review Terraform changes, it also needs `terraform`.

There is no signed download yet, so you build the app yourself. You need [Rust](https://rustup.rs/), the Xcode command line tools (`xcode-select --install`), and Python 3.

1. Build the app from source.

	```sh
	git clone https://github.com/yuki-uchida/bicuspid.git
	cd bicuspid
	scripts/package-macos.sh
	```

2. Open `Bicuspid-<version>.dmg` in `dist`, and move **Bicuspid** to **Applications**.
3. To use the command in a terminal, link to it.

	```sh
	sudo ln -s /Applications/Bicuspid.app/Contents/MacOS/bicuspid /usr/local/bin/bicuspid
	```

On Linux, only the `bicuspid` command is available. It needs Rust 1.100 or later. If your Rust is older, run `rustup update stable` first.

```sh
cargo install --locked --git https://github.com/yuki-uchida/bicuspid bicuspid-cli
```

Bicuspid has been tested only on a local Kubernetes cluster (kind). Before you use it on a production GKE cluster, [go through one deploy on a test cluster](docs/setup.md#6-本番の前に検証用のクラスタで-1-回通す).

## Read next

These documents are in Japanese.

| Goal | Document |
| --- | --- |
| Try the screens without a cluster | [Practice with a recording](docs/tutorial.md) |
| Update a sample app on a local Kubernetes cluster | [Sample app](examples/shop/README.md) |
| Set Bicuspid up for your team | [Setup](docs/setup.md) |
| Learn what the symbols in the picture mean | [How to read the picture](docs/pictures.md) |
| Review and apply a change to a release | [Review and apply a change](docs/deploy.md) |
| Apply a Terraform change | [Apply a Terraform change](docs/terraform.md) |
| Look up settings, exit codes, and terms | [Reference](docs/reference.md) |
| See what Bicuspid reads and what it keeps | [Safety](docs/safety.md) |

## Develop

`rust-toolchain.toml` sets the Rust version.

```sh
scripts/check.sh                          # run this before you send a change; CI runs the same script
cargo run -p bicuspid-app                 # the app
cargo run -p bicuspid-cli -- --help       # the command
scripts/package-macos.sh                  # builds a dmg in dist/
```

| Path | Contents |
| --- | --- |
| `crates/core` | Reading, rules, the content of the picture (`scene.rs`, `tf/estate.rs`), and recordings. It has no user interface |
| `crates/cli` | The `bicuspid` command |
| `crates/app` | The desktop app. `stage/` draws the picture: `flow.rs` draws the flow, and `floor.rs` draws the zones and nodes |
| `crates/core/tests/recordings` | Deploys on a real cluster, recorded with `bicuspid watch --save` |
| `crates/core/tests/rendered` | A large public chart ([moq-wasm](https://github.com/nttcom/moq-wasm), MIT, see `LICENSE` in the same folder), rendered with different values by `scripts/render-scenarios.sh` |
| `crates/core/tests/cluster` | Responses of a real cluster (`scripts/capture-cluster.sh`) |
| `crates/core/tests/terraform` | Plans and states from the real Terraform (`scripts/terraform-fixtures.sh`) |

To add a rule, add one function to one of these files and register it in the table at the top of the file. `scripts/planted-failures.sh` removes the rules one at a time and checks that a test fails each time.

| File | What its rules cover |
| --- | --- |
| `crates/core/src/assess/rules.rs` | Any Helm release |
| `crates/core/src/assess/moq_wasm.rs` | One specific app. At present that is moq-wasm, and the rules run only for releases that carry its label |
| `crates/core/src/tf/judge.rs` | Terraform changes |

## License

Bicuspid is available under either the [MIT license](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option. The icons on the screens come from [Lucide](https://lucide.dev) (ISC and MIT). `Bicuspid.app/Contents/Resources/THIRD-PARTY-LICENSES.txt` lists the licenses of everything that is built into the app.

Unless you state otherwise, any change you send is accepted under the same two licenses.
