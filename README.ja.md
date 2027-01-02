# RunnerLanes

[English](README.md) · [設計](docs/architecture.md) · [開発への参加](CONTRIBUTING.md) · [開発ツールと依存](docs/development-tools.ja.md) · [CI](https://github.com/dolquis/RunnerLanes/actions/workflows/ci.yml)

1件のプルリクエストで走る独立した検査を、手元の複数のPCに振り分けるためのツールです。空きが足りないジョブには、あらかじめ指定したGitHub-hostedランナーを使う設計です。

**現在は試作段階です。** 外部依存のないRustライブラリ（ジョブの配分、信頼判定・秘匿のオフライン検査、[ランナー一覧からの経路選択](docs/selector.md)、[1台1枠の占有管理](docs/host-supervisor.md)）、架空の3台で動きを確認できるサンプル、検査ごとに実行先を選ぶ[再利用可能なワークフロー](docs/selector.md#set-up-a-repository)があります。ライブラリとサンプルには、通信も認証情報も不要です。ワークフローは、呼び出し側のリポジトリが渡すトークンでランナーの一覧を読み取ります。呼び出し側のワークフローで使う[アクション](docs/selector.md#require-every-check)は、必須の検査が1つでも実行されていなければ失敗します。どちらも、確認は架空のデータだけで行っています。検査が始まらないときは、[人がHostedで再実行します](docs/recovery.md)。占有管理のライブラリ用に、ランナーの登録と削除を行う[GitHubクライアント](docs/host-supervisor.md#talk-to-github)も別にあります。こちらも確認は架空のデータだけで、使うプログラムはまだありません。実機とつなぐ部品と常駐サービスもまだありません。ここにあるプログラムは、実機へのランナー登録、GitHubへのジョブ投入、ワークフロー変更を行いません。

## 1件のPRを試す

安定版のRustとCargoを用意し、リポジトリのルートで実行します。

```sh
cargo run --locked --offline --example one_pr
cargo test --locked --offline --workspace --all-targets
```

| 検査 | 配分先 | 理由 |
| --- | --- | --- |
| macOS arm64 | `mini-macos` | `Assigned`。Linux VMも使えるMacを空ける |
| Linux arm64 | `laptop-linux-vm` | `Assigned`。このVMに対応する唯一のPC |
| Windows x64 | `tower-windows` | `Assigned`。Windows側で1枠を使用 |
| Linux x64 | `hosted-linux` | `SlotTaken`。同じPCのWSL2はWindowsと処理枠を共有 |

[サンプル](crates/planner/examples/one_pr.rs)の`MACHINES`からminiを外すと、1台減ったときの挙動を確認できます。変えたままでは元の例を確かめるテストが失敗するので、試した後は元に戻してください。検査ごとの許可候補、Hostedの代替先、優先度は、版の付いた定義にまとめます。定義に誤りがあれば、配分の前にエラーを返します。割り当て済みの検査も移し替えて、手元のPCに載る件数を必ず最大にします。枠が足りないときは優先度の高い検査から載せ、同じ優先度なら入力順です。どの検査にも配分先と[理由](docs/architecture.md#checks-with-a-policy)を返します。実行時間の予測や予約は今後の開発項目です。

[合成データを使ったテスト](tools/dependencies/tests/simulation.rs)で、API の障害と同じ物理機を取り合う状況を再現できます。[並列開発の手順](docs/parallel-development.md)では複数の作業ツリーでビルドを試せます。

## 開発予定

1. 各ジョブを投入する前に、OSとCPUに合う空き枠か、設定済みのHostedを選ぶ。必須チェックの成否を維持する。
2. Windows x64、Apple Silicon Mac、WSL2、Linux VMを管理し、同じ物理PCの負荷をまとめて制限する。
3. CLI、Windows通知領域、Macのメニューバーから稼働状況を確認し、新規受付の停止や実行中ジョブの完了後停止を行う。最後の必須チェックまでの時間を計測する。

再利用可能なワークフローとアクションは、1の最初の部分です。残りは今後開発します。GitHub Actionsがジョブを実行します。並列化する検査を、利用側のワークフローで独立したジョブやテスト分割として定義します。1ジョブ内の手順の自動分割や実行中の移送は行いません。

この公開リポジトリのCIはGitHub-hosted専用です。公開PRから個人のPCを利用できる設定は避けてください。[セキュリティ方針](SECURITY.md)と[Apache-2.0ライセンス](LICENSE)を参照してください。
