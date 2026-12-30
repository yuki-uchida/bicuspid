# リファレンス

## bicuspid.toml

パスは、このファイルからの相対パスで書きます。知らない項目があると、開くときにエラーになります。

| 項目 | 必須 | 意味 |
| --- | --- | --- |
| `schema` | はい | `1` |
| `[[environment]]` | はい | 環境 1 つにつき 1 回書く |
| `name` | はい | `--env` で指定する名前 |
| `label` | | 画面に出す名前 |
| `production` | | `true` にすると赤い **本番** の印を付ける |
| `context` | はい | `kubectl` の context |
| `server` | | API サーバーの URL。違うクラスタへの接続を拒否する。本番で省くと `bicuspid doctor` が `✗` にする |
| `namespace` | はい | リリースの namespace |
| `release` | はい | Helm のリリース名 |
| `chart` | はい | チャートのフォルダ |
| `values` | | `helm upgrade` に渡すファイル。後のものが優先 |
| `[environment.load]` | | Pod ごとの数を図に出す場合に書く |
| `source` | はい | `"prometheus"`。[アプリごとの判定](#アプリごとの判定) に、ほかの読み方がある |
| `name` | はい | 数の呼び名。`接続`、`リクエスト/秒` など |
| `service` | はい | Prometheus の Service。`NAMESPACE/NAME:PORT` |
| `query` | はい | `pod` のラベルごとに 1 つの数になる PromQL |
| `rate` | | `true` なら、リクエスト/秒のように流れていく数。省くと、接続のように Pod が抱える数 |
| `[environment.terraform]` | | Terraform も見る場合に書く |
| `dir` | はい | `terraform init` を済ませたフォルダ |
| `plan` | | `terraform plan -out` のファイル。`terraform show -json` の `.json` も確認できるが、適用のコマンドは出ない |
| `log` | | `terraform apply -json` の出力を書くファイル。フォルダがなければ、適用のコマンドが作る |

## 言葉

| 言葉 | 意味 |
| --- | --- |
| ワークロード | 同じ中身の Pod のまとまり。Deployment、StatefulSet、DaemonSet |
| 入口 | 外からの接続が最初に届く所。Ingress か、`LoadBalancer` か `NodePort` の Service。どちらもないリリースでは、だれからも呼ばれていない Service |
| 接続を受ける | 入口の先にあるワークロード |
| 待機 | 入口の先にあるワークロードと組になっていて、入口からつながっていないもの |
| 起動前 | 待機の側で、Ready の Pod が 1 台もないもの |
| 内側 | 入口からつながっていないワークロード。リリースの中から呼び出されるものが多い |
| 停止（ワークロード） | 台数が 0 のもの |
| 呼び出し先 | 環境変数、引数、ConfigMap に書いてある Service の名前から分かるつながり。通信は見ていない |

## 重さと判定

| 重さ | 意味 | 適用のコマンド |
| --- | --- | --- |
| 停止 | 適用すると壊れる。先に直す | 出ない |
| 未確認 | Bicuspid が確かめられない。人が確かめる | **理解しました** の後に出る |
| 注意 | 頼んだとおりに動くが、影響がある | **理解しました** の後に出る |
| 参考 | 知っておくとよい | 影響しない |

## コマンド

`--config` を省くと、今のフォルダから上へ `bicuspid.toml` を探します。環境が 1 つなら `--env` も省けます。

| コマンド | すること |
| --- | --- |
| `bicuspid status` | 今の状態を表示する |
| `bicuspid check` | Helm の変更を確かめる。`--plan` で plan の中の `helm_release` を確かめる |
| `bicuspid watch` | 適用中の動きを追う |
| `bicuspid tf status` | Terraform の state を種類ごとに表示する |
| `bicuspid tf check` | plan 全体を確かめる |
| `bicuspid tf watch` | `terraform apply -json` のログを追う |
| `bicuspid doctor` | 必要なコマンド、接続、権限を調べる |
| `bicuspid init` | 設定のひな形を作る |

| 終了コード | `check`、`tf check` | `watch` |
| --- | --- | --- |
| 0 | 適用できる、または変更がない | 確認どおりに終わった |
| 1 | 確かめられなかった | 終わらなかった |
| 2 | 停止 | |
| 3 | 人の確認が必要 | 終わったが、確かめることがある |

コマンドの `bicuspid` は、適用のコマンドを出しません。確認した人の記録が残るアプリだけが出します。

## キーボード

| キー | すること |
| --- | --- |
| ⌘1、⌘2、⌘3 | **現状**、**変更**、**ライブ** を開く |
| ⌘R | いま読み直す |
| ⌘O | 設定を開く |
| ⇧⌘O | 記録か確認ファイルを開く |
| Tab、Enter | 図の部品を順に移る、説明を開く |
| ⌘Q | 終了する |

## 読み取りの間隔

**ライブ** を開いている間と、適用を記録している間は 2 秒ごとに読みます。それ以外は、選んでいる環境だけを 10 秒ごとに読みます。

`適用中の動き.jsonl` には、何かが起きてから 1 分間はすべての読み取りを残します。何も起きない時間が続くと、間隔を少しずつ広げます。長く読めなかった時間と、見守りを終えた理由も残します。

## ファイルの場所

| 場所 | 中身 |
| --- | --- |
| `~/Library/Application Support/Bicuspid/settings.json` | 最後に開いた設定、確認した人の名前、図と一覧のどちらで見るか、図の動きを止めているか |
| `~/Library/Application Support/Bicuspid/records/<日時>-<環境>/確認の記録.md` | だれが何を理解して適用したか |
| 同じフォルダの `確認.json` | 確認の元になった情報。アプリで開ける |
| 同じフォルダの `確認した入力.sha256` | 確認したチャート、values、plan の指紋。適用のコマンドが、変わっていないことを確かめるのに使う |
| 同じフォルダの `適用中の動き.jsonl` | 適用中の様子。アプリで再生できる |

記録は自動では消えません。適用のコマンドを実行する前に、フォルダを動かしたり消したりしないでください。

## 対応するもの

- Helm 3 と 4 で入れたリリース。`helm_release` を使った Terraform の plan も同じように見る。
- Deployment、StatefulSet、DaemonSet、Service、Ingress。Pod の置き場所を決める設定、ボリューム、HorizontalPodAutoscaler、Helm の hook も判定に使う。PodDisruptionBudget の変更は図に出すだけで、判定には使わない。
- Terraform は `google` provider の GKE、Compute Engine、Cloud SQL、BigQuery、Cloud Run、Cloud Storage、VPC、IAM の主な変更を説明できます。それ以外は **未確認** になります。

## まだ読まないもの

- Gateway API の `HTTPRoute`、Argo Rollouts、Istio の `VirtualService`。変わるときは **未確認** になり、図の入口には出ません。
- `kubectl apply` や Kustomize だけで入れたもの。
- 1 つの図に入るのは、1 つのリリースです。ほかのリリースとのつながりは出ません。

## アプリごとの判定

Kubernetes の設定だけでは分からない決まりを持つアプリには、専用の判定を足せます。目印のあるリリースでだけ動き、ほかのリリースには何も出しません。いまは 1 つだけです。

| アプリ | 目印 | 文書 |
| --- | --- | --- |
| [moq-wasm](https://github.com/nttcom/moq-wasm) | `moq-wasm.io/relay-group` | [moq-wasm のリレーを切り替える](moq-wasm.md) |
