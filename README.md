# Bicuspid

Bicuspid（二尖弁）は、デプロイを理解しながら進めるためのデスクトップアプリです。「いま何が動いているか」「適用すると何が変わるか」「適用中に何が起きているか」を、同じ 1 枚の図で見せます。Kubernetes に Helm で入れたリリースと、Terraform で作った Google Cloud の構成を扱います。

![変更の確認](docs/images/change.png)

_Bicuspid is a desktop app that shows what a Helm or Terraform deploy will change, and follows it while you apply it. It never writes to your cluster. The app and the documents are in Japanese._

Bicuspid はクラスタにも Google Cloud にも書き込みません。変更は、Bicuspid が最後に渡すコマンドを、あなたが自分の端末で実行して適用します。

- **現状**: 外からの接続がどこに入り、どの Pod が受け、何を呼び出しているかを見ます。GKE、Cloud SQL、Compute Engine、BigQuery、Cloud Run は、Terraform の state から VPC とサブネットの入れ子の図にします。
- **変更**: 「いま」から「落ち着いた後」までを 4 つの場面で順に見ます。変わる所だけに色が付きます。止めるべき理由があれば、図の中の場所と、根拠、直し方を示します。
- **ライブ**: 適用している間、Pod が入れ替わり、接続が移る様子を見守り、そのまま記録に残します。

次の動画は、見本の店を blue から green へ切り替える記録です。3 つの画面を順に見ます（43 秒、音なし）。

https://github.com/user-attachments/assets/3414ed7e-7d4f-4e62-8b22-3497b0d75538

ふだんの大きさのリリースなら、図は 1 つの画面に収まります。上に接続の流れ、下に Pod が動いているゾーンとノードを描きます。記号の意味は [図の見かた](docs/pictures.md) にあります。

## 入れる

macOS 13 以降で動きます。`kubectl` と `helm` が必要です。Terraform の変更も見る場合は `terraform` も必要です。

署名した配布物は、まだありません。手元で作ります。[Rust](https://rustup.rs/)、Xcode のコマンドラインツール（`xcode-select --install`）、Python 3 が必要です。

1. ソースからアプリを作ります。

	```sh
	git clone https://github.com/yuki-uchida/bicuspid.git
	cd bicuspid
	scripts/package-macos.sh
	```

2. `dist` にできた `Bicuspid-<version>.dmg` を開き、**Bicuspid** を **Applications** に入れます。
3. 端末でも使う場合は、コマンドにリンクを張ります。

	```sh
	sudo ln -s /Applications/Bicuspid.app/Contents/MacOS/bicuspid /usr/local/bin/bicuspid
	```

Linux では、コマンドの `bicuspid` だけを使えます。Rust 1.100 以降が必要です。古いときは、先に `rustup update stable` を実行します。

```sh
cargo install --locked --git https://github.com/yuki-uchida/bicuspid bicuspid-cli
```

動作は、手元の Kubernetes（kind）でだけ確かめています。GKE の本番で使う前に、[検証用のクラスタで 1 回通して](docs/setup.md#6-本番の前に検証用のクラスタで-1-回通す)ください。

## 次に読むもの

| したいこと | 文書 |
| --- | --- |
| クラスタなしで画面に慣れる | [記録で練習する](docs/tutorial.md) |
| 手元の Kubernetes で、見本のアプリを本当に更新してみる | [見本のアプリ](examples/shop/README.md) |
| チームで使えるようにする | [チームに導入する](docs/setup.md) |
| 図の記号の意味を知る | [図の見かた](docs/pictures.md) |
| リリースの変更を確かめて適用する | [変更を確かめて適用する](docs/deploy.md) |
| Terraform の変更を適用する | [Terraform の変更を適用する](docs/terraform.md) |
| 設定項目、終了コード、言葉の意味を調べる | [リファレンス](docs/reference.md) |
| 何を読み、何を残すのかを知る | [安全のしくみ](docs/safety.md) |

## 開発する

Rust のバージョンは `rust-toolchain.toml` が決めます。

```sh
scripts/check.sh                          # 変更を送る前に通すもの。CI も同じものを動かす
cargo run -p bicuspid-app                  # アプリ
cargo run -p bicuspid-cli -- --help        # コマンド
scripts/package-macos.sh                  # dist/ に dmg を作る
```

| 場所 | 中身 |
| --- | --- |
| `crates/core` | 読み取り、判定、図に描く内容（`scene.rs`、`tf/estate.rs`）、記録。画面を持たない |
| `crates/cli` | `bicuspid` コマンド |
| `crates/app` | デスクトップアプリ。図の描き方は `stage/` にあり、流れは `flow.rs`、ゾーンとノードは `floor.rs` |
| `crates/core/tests/recordings` | 本物のクラスタでの適用を、`bicuspid watch --save` で記録したもの |
| `crates/core/tests/rendered` | 公開されている大きめのチャート（[moq-wasm](https://github.com/nttcom/moq-wasm)、MIT、同じ場所の `LICENSE`）を、いろいろな values で展開した結果（`scripts/render-scenarios.sh`） |
| `crates/core/tests/cluster` | 本物のクラスタの応答（`scripts/capture-cluster.sh`） |
| `crates/core/tests/terraform` | 本物の Terraform の plan と state（`scripts/terraform-fixtures.sh`） |

判定を足すときは、次のファイルに関数を 1 つ足し、先頭の表に登録します。`scripts/planted-failures.sh` は判定を 1 つずつ外し、テストが必ず落ちることを確かめます。

| ファイル | 判定するもの |
| --- | --- |
| `crates/core/src/assess/rules.rs` | どの Helm リリースにも当てはまること |
| `crates/core/src/assess/moq_wasm.rs` | 特定のアプリだけに当てはまること。いまは moq-wasm だけで、そのラベルがあるリリースでだけ動く |
| `crates/core/src/tf/judge.rs` | Terraform の変更 |

## ライセンス

[MIT](LICENSE-MIT) か [Apache-2.0](LICENSE-APACHE) の、どちらかを選んで使えます。アイコンは [Lucide](https://lucide.dev)（ISC と MIT）です。アプリに入っている部品のライセンスは、`Bicuspid.app/Contents/Resources/THIRD-PARTY-LICENSES.txt` にまとめています。

特に断りなく送られた変更は、同じ 2 つのライセンスで受け取ります。
