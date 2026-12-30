# チームに導入する

1 人が設定を作ってリポジトリに置き、全員が同じ設定を開きます。

## 1. 権限を用意する

Cutover は、あなたの `kubectl` の権限でクラスタを読みます。読み取りだけの権限を [rbac.yaml](rbac.yaml) に用意しました。

1. `namespace` と `subjects` を、自分たちのものに書き換えます。
2. クラスタの管理者が `kubectl apply -f rbac.yaml` を実行します。

`cutover-sessions` は `pods/exec` を許す強い権限です。渡せない場合は外します。そのときはセッション数が **未確認** になります。

## 2. 設定を作る

1. 運用のファイルを置くリポジトリで、ひな形を作ります。

	```sh
	cutover init
	```

2. `cutover.toml` の `context`、`namespace`、`release`、`chart`、`values` を書き換えます。`values` には、`helm upgrade` に渡すファイルをすべて、同じ順に書きます。
3. 本番の環境には `production = true` を付けます。画面に赤い **本番** の印が出ます。
4. 本番の環境には `server` も書きます。`kubectl` の接続先が別のクラスタに変わったとき、Cutover が接続を拒否します。値は `cutover doctor` の **接続先** に出ます。本番に `server` がないと、`cutover doctor` は `✗` を出します。

項目の一覧は [リファレンス](reference.md#cutovertoml) にあります。

## 3. 動くか確かめる

```sh
cutover doctor --env production
```

すべて `✓` になれば使えます。`✗` の行には、足りないものと、ないと何が分からなくなるかが書いてあります。

## 4. 配る

1. `cutover.toml` をコミットします。
2. 各自が Cutover を開き、**チームの設定を開く** で手元の `cutover.toml` を選びます。次からは自動で開きます。
3. 最初に [記録で練習する](tutorial.md) を全員が 1 回通します。

`cutover.toml` を書き換えたら、**設定を開く** で開き直します。

## 5. 本番の前に、検証用の GKE で 1 回通す

Cutover 1.0 の切り替えは、手元の Kubernetes（kind）でだけ確かめています。GKE では動きが違うかもしれないため、本番に使う前に検証用のクラスタで確かめます。

1. 検証用の GKE に、本番と同じ形の values でリリースを入れます。リレーは 2 台以上にします。
2. `cutover.toml` に検証用の環境を足し、`cutover doctor` を通します。
3. クライアントを数台つないだまま、[リレーを止めずに切り替える](cutover.md) の手順 1/2 と 2/2 を行います。
4. 次の 3 つを確かめます。
	- 共有アドレスからつないだクライアントにも GOAWAY が届き、新しいリレーへ移る。kind では届きませんでした。
	- **ライブ** のセッション数が、つないだクライアントの数と合う。
	- 各リレーの外部 IP が **現状** に出る。
5. 記録のフォルダを残し、**記録・確認ファイルを開く** で全員が見直します。

どれかが違ったら、本番には使わず、記録を添えて Cutover の担当者に知らせます。

## 6. CI で確かめる（任意）

values を変えるプルリクエストで `cutover check` を動かすと、止めるべき変更をレビューの前に見つけられます。クラスタを読める CI のジョブに、次の手順を足します。

```sh
status=0
cutover check --env production --save review.json --format markdown > review.md || status=$?
cat review.md >> "$GITHUB_STEP_SUMMARY"
case $status in
  0|3) ;;              # 3 は人の確認が必要。適用する人がアプリで確認します
  *) exit $status ;;   # 1 は確かめられなかった、2 は停止
esac
```

`review.json` を成果物として残すと、アプリの **記録・確認ファイルを開く** で同じ内容を見られます。

## 自分たちで配布物を作る

```sh
TARGETS="aarch64-apple-darwin x86_64-apple-darwin" \
SIGN_IDENTITY="Developer ID Application: ..." \
NOTARY_PROFILE=<profile> \
scripts/package-macos.sh
```

`NOTARY_PROFILE` は `xcrun notarytool store-credentials` で作ります。`SIGN_IDENTITY` を省くと署名のない配布物になり、ほかの Mac では macOS が起動を止めます。
