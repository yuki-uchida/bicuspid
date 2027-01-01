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

Bicuspid runs on Apple Silicon Macs with macOS 15 or later. It needs `kubectl` and `helm`. To review Terraform changes, it also needs `terraform`.

There is no signed download yet, so you build the app yourself. You need [Blood 0.0.28](https://github.com/anomalyco/blood/releases/tag/v0.0.28) and Xcode Command Line Tools 16.3 or later.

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

On Linux, only the `bicuspid` command is available. Install Blood 0.0.28 and Clang 16 or later.

```sh
git clone https://github.com/yuki-uchida/bicuspid.git
cd bicuspid
blood build --release bicuspid.cli.main -o bicuspid
install -Dm755 bicuspid ~/.local/bin/bicuspid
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

`workspace.blood` pins the Blood version.

```sh
scripts/check.sh                          # run this before you send a change; CI runs the same script
blood run bicuspid.app.main                 # the app
blood run bicuspid.cli.main -- --help       # the command
scripts/package-macos.sh                  # builds a dmg in dist/
```

| Path | Contents |
| --- | --- |
| `core` | Reading, rules, the content of the picture (`scene.blood`, `estate.blood`), and recordings. It has no user interface |
| `cli` | The `bicuspid` command |
| `app` | The desktop app. `stage/` draws the picture: `flow.blood` draws the flow, and `floor.blood` draws the zones and nodes |
| `fixtures/recordings` | Deploys on a real cluster, recorded with `bicuspid watch --save` |
| `fixtures/rendered` | A large public chart ([moq-wasm](https://github.com/nttcom/moq-wasm), MIT, see `LICENSE` in the same folder), rendered with different values by `scripts/render-scenarios.sh` |
| `fixtures/cluster` | Responses of a real cluster (`scripts/capture-cluster.sh`) |
| `fixtures/terraform` | Plans and states from the real Terraform (`scripts/terraform-fixtures.sh`) |

To add a rule, add one function to one of these files and register it in the table at the top of the file. `scripts/planted-failures.sh` removes the rules one at a time and checks that a test fails each time.

| File | What its rules cover |
| --- | --- |
| `core/rules.blood` | Any Helm release |
| `core/moq_wasm.blood` | One specific app. At present that is moq-wasm, and the rules run only for releases that carry its label |
| `core/tf_judge.blood` | Terraform changes |

## License

Bicuspid is available under either the [MIT license](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option. The icons on the screens come from [Lucide](https://lucide.dev) (ISC and MIT). `Bicuspid.app/Contents/Resources/THIRD-PARTY-LICENSES.txt` lists the licenses of everything that is built into the app.

Unless you state otherwise, any change you send is accepted under the same two licenses.
