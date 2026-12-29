# リファレンス

## cutover.toml

パスは、このファイルからの相対パスで書きます。知らない項目があると、開くときにエラーになります。

| 項目 | 必須 | 意味 |
| --- | --- | --- |
| `schema` | はい | `1` |
| `[[environment]]` | はい | 環境 1 つにつき 1 回書く |
| `name` | はい | `--env` で指定する名前 |
| `label` | | 画面に出す名前 |
| `production` | | `true` にすると赤い **本番** の印を付ける |
| `context` | はい | `kubectl` の context |
| `server` | | API サーバーの URL。違うクラスタへの接続を拒否する |
| `namespace` | はい | リリースの namespace |
| `release` | はい | Helm のリリース名 |
| `chart` | はい | moq-wasm のチャートのフォルダ |
| `values` | | `helm upgrade` に渡すファイル。後のものが優先 |
| `sessions` | | `"none"`（既定）か `"redis-exec"`。後者はセッション数を Redis から読む |
| `[environment.terraform]` | | Terraform も見る場合に書く |
| `dir` | はい | `terraform init` を済ませたフォルダ |
| `plan` | | `terraform plan -out` のファイル。`terraform show -json` の `.json` も確認できるが、適用のコマンドは出ない |
| `log` | | `terraform apply -json` の出力を書くファイル |

## 言葉

| 言葉 | 意味 |
| --- | --- |
| 現用 | 共有アドレスの先にあり、新しい接続を受けるグループ |
| 待機 | 動いているが、共有アドレスの先にないグループ |
| 停止（グループ） | リレーが 1 台もないグループ |
| 共有アドレス | すべてのクライアントが最初につなぐ Service |
| 公開名 | リレー 1 台ずつの名前。GOAWAY はこの名前へ案内する |
| GOAWAY | リレーがクライアントに「別のリレーへ移って」と伝える合図 |

## 重さと判定

| 重さ | 意味 | 適用のコマンド |
| --- | --- | --- |
| 停止 | 適用すると壊れる。先に直す | 出ない |
| 未確認 | Cutover が確かめられない。人が確かめる | **理解しました** の後に出る |
| 注意 | 頼んだとおりに動くが、影響がある | **理解しました** の後に出る |
| 参考 | 知っておくとよい | 影響しない |

## コマンド

`--config` を省くと、今のフォルダから上へ `cutover.toml` を探します。環境が 1 つなら `--env` も省けます。

| コマンド | すること |
| --- | --- |
| `cutover status` | 今の状態を表示する |
| `cutover check` | Helm の変更を確かめる。`--plan` で plan の中の `helm_release` を確かめる |
| `cutover watch` | 適用中の動きを追う |
| `cutover tf status` | Terraform の state を種類ごとに表示する |
| `cutover tf check` | plan 全体を確かめる |
| `cutover tf watch` | `terraform apply -json` のログを追う |
| `cutover doctor` | 必要なコマンド、接続、権限を調べる |
| `cutover init` | 設定のひな形を作る |

| 終了コード | `check`、`tf check` | `watch` |
| --- | --- | --- |
| 0 | 適用できる、または変更がない | 確認どおりに終わった |
| 1 | 確かめられなかった | 終わらなかった |
| 2 | 停止 | |
| 3 | 人の確認が必要 | 終わったが、確かめることがある |

コマンドの `cutover` は、適用のコマンドを出しません。確認した人の記録が残るアプリだけが出します。

## キーボード

| キー | すること |
| --- | --- |
| ⌘1、⌘2、⌘3 | **現状**、**変更**、**ライブ** を開く |
| ⌘R | いま読み直す |
| ⌘O | 設定を開く |
| ⇧⌘O | 記録か確認ファイルを開く |
| ⌘Q | 終了する |

## 読み取りの間隔

**ライブ** を開いている間と、適用を記録している間は 2 秒ごとに読みます。それ以外は、選んでいる環境だけを 10 秒ごとに読みます。

## ファイルの場所

| 場所 | 中身 |
| --- | --- |
| `~/Library/Application Support/Cutover/settings.json` | 最後に開いた設定と、確認した人の名前 |
| `~/Library/Application Support/Cutover/records/<日時>-<環境>/確認の記録.md` | だれが何を理解して適用したか |
| 同じフォルダの `確認.json` | 確認の元になった情報。アプリで開ける |
| 同じフォルダの `適用中の動き.jsonl` | 適用中の様子。アプリで再生できる |

記録は自動では消えません。

## 対応するもの

- moq-wasm のチャート 0.1.0（コミット `994e242`）で確かめています。ほかの版でも、リレーの台数、グループ、共有アドレスの書き方が同じなら動きます。
- Terraform は `google` provider の GKE、Compute Engine、Cloud SQL、BigQuery、Cloud Run、Cloud Storage、VPC、IAM の主な変更を説明できます。それ以外は **未確認** になります。
