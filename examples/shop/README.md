# 見本のアプリ

手元の Kubernetes に小さな店を作り、Bicuspid で更新します。[kind](https://kind.sigs.k8s.io/) と Docker、`kubectl`、`helm` が必要です。片付けまで 20 分ほどかかります。

店は、入口の Ingress、2 組の `web`（blue と green）、`api`、`worker`、Redis、PostgreSQL でできています。`web`、`api`、`worker` には [podinfo](https://github.com/stefanprodan/podinfo) を使います。3 人の訪問者がリクエストを送り続け、Prometheus が Pod ごとの数を数えます。

コマンドは、すべてこのフォルダで実行します。

## 用意する

```sh
kind create cluster --name bicuspid-shop --config cluster/kind.yaml
kubectl apply -f cluster/monitoring.yaml
helm install shop chart --namespace shop --create-namespace --values values/1-start.yaml --wait
bicuspid doctor
```

`bicuspid doctor` の行がすべて `✓` になれば、用意は終わりです。訪問者が数え始めるまで、30 秒ほど待ちます。

## 更新する

Bicuspid を開き、**設定を開く** で、このフォルダの `bicuspid.toml` を選びます。**現状** に、訪問者から `shop-web-blue` へ向かう流れが出ます。

次の 3 つを、順に適用します。**変更** には、はじめから `2-api.yaml` が入っています。2 つ目からは、入っているファイルを右の **×** で外し、**values を追加** で次のファイルを選びます。どれも [変更を確かめて適用する](../../docs/deploy.md) の手順で進めます。

| ファイル | 起きること | 図で見るところ |
| --- | --- | --- |
| `values/2-api.yaml` | `api` を 7.1.0 にする。3 台が順に入れ替わる | 新しい Pod が現れてから、前の Pod が 1 台ずつ止まる |
| `values/3-green.yaml` | `web` の新しい版を green で起動する | 入口の矢印は blue を向いたまま |
| `values/4-switch.yaml` | 入口を green へ切り替え、blue を止める | 矢印と流れが green へ移る。Bicuspid は、同時に止めることへの注意を出す |

端末だけで試すこともできます。1 つ目の端末で見守りを始め、2 つ目で適用します。

```sh
bicuspid check --values values/2-api.yaml --save review.json
bicuspid watch --review review.json --save watched.jsonl
```

```sh
helm upgrade shop chart --namespace shop --reset-values --values values/2-api.yaml
```

`watched.jsonl` は、アプリの **記録・確認ファイルを開く** で再生できます。アプリの **記録で練習する** で出る記録は、`4-switch.yaml` をこの方法で記録したものです。

## 片付ける

```sh
kind delete cluster --name bicuspid-shop
```
