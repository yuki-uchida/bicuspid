# チームに導入する

1 人が設定を作ってリポジトリに置き、全員が同じ設定を開きます。

## 1. 権限を用意する

Bicuspid は、あなたの `kubectl` の権限でクラスタを読みます。読み取りだけの権限を [rbac.yaml](rbac.yaml) に用意しました。

1. `namespace` と `subjects` を、自分たちのものに書き換えます。
2. クラスタの管理者が `kubectl apply -f rbac.yaml` を実行します。

`bicuspid-prometheus` は、Pod ごとの数を Prometheus から読むときにだけ使います。読まない場合は外します。

## 2. 設定を作る

1. 運用のファイルを置くリポジトリで、ひな形を作ります。

	```sh
	bicuspid init
	```

2. `bicuspid.toml` の `context`、`namespace`、`release`、`chart`、`values` を書き換えます。`values` には、`helm upgrade` に渡すファイルをすべて、同じ順に書きます。
3. 本番の環境には `production = true` を付けます。画面に赤い **本番** の印が出ます。
4. 本番の環境には `server` も書きます。`kubectl` の接続先が別のクラスタに変わったとき、Bicuspid が接続を拒否します。値は `bicuspid doctor` の **接続先** に出ます。本番に `server` がないと、`bicuspid doctor` は `✗` を出します。

項目の一覧は [リファレンス](reference.md#bicuspidtoml) にあります。

## 3. Pod ごとの数を出す（任意）

接続数やリクエスト数を Prometheus で集めていれば、図に出せます。切り替えの間に、接続がどちらの側へ移ったかを数で確かめられます。環境の下に書き足します。

```toml
[environment.load]
source = "prometheus"
name = "接続"
service = "monitoring/prometheus-server:80"
query = 'sum by (pod) (http_open_connections{namespace="shop"})'
```

- `query` の結果は、`pod` のラベルごとに 1 つの数にします。値が返らない Pod は、0 ではなく **?** になります。ただし、起動中でまだ Ready になっていない Pod は 0 と数え、1 台も値が返らないプログラムには数を出しません。まだ 1 件も受けていない Pod を 0 と数えたいときは、式の終わりに `or sum by (pod) (up{namespace="shop"} * 0)` を足します。
- リクエスト/秒のように、Pod が抱えずに流れていく数には `rate = true` を付けます。付けないと、Pod が止まるときに「残っていた」と数えてしまいます。
- 小数は四捨五入します。0 より大きい値は、小さくても 1 と数えます。

Bicuspid は、API サーバーを通して Prometheus に GET で問い合わせます。Prometheus を外へ公開する必要はありません。

## 4. 動くか確かめる

```sh
bicuspid doctor --env production
```

すべて `✓` になれば使えます。`✗` の行には、足りないものと、ないと何が分からなくなるかが書いてあります。

## 5. 配る

1. `bicuspid.toml` をコミットします。
2. 各自が Bicuspid を開き、**チームの設定を開く** で手元の `bicuspid.toml` を選びます。次からは自動で開きます。
3. 最初に [記録で練習する](tutorial.md) を全員が 1 回通します。

`bicuspid.toml` を書き換えたら、**設定を開く** で開き直します。

## 6. 本番の前に、検証用のクラスタで 1 回通す

Bicuspid は、手元の Kubernetes（kind）でだけ、適用から見守りまでを通して確かめています。GKE など、ほかの環境では動きが違うかもしれません。本番に使う前に、検証用のクラスタで確かめます。

1. 検証用のクラスタに、本番と同じ形の values でリリースを入れます。
2. `bicuspid.toml` に検証用の環境を足し、`bicuspid doctor` を通します。
3. [変更を確かめて適用する](deploy.md) の手順で、イメージの更新と、入口の切り替えを 1 回ずつ行います。
4. 次の 3 つを確かめます。
	- **現状** の図の、入口から Pod までのつながりが、実際の構成と合う。
	- 数を出している場合は、図の数が、いつも見ている監視の画面と合う。
	- **ライブ** の **進み具合** が、最後まで緑になる。
5. 記録のフォルダを残し、**記録・確認ファイルを開く** で全員が見直します。

## 7. CI で確かめる（任意）

values を変えるプルリクエストで `bicuspid check` を動かすと、止めるべき変更をレビューの前に見つけられます。クラスタを読める CI のジョブに、次の手順を足します。

```sh
status=0
bicuspid check --env production --save review.json --format markdown > review.md || status=$?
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
