# RunnerLanes の開発ツールと依存の選び方

[配分ライブラリ](../crates/planner/src/lib.rs)の検証には、安定版 Rust と Clippy を使う。
手元の検査で最初に加えるなら、ワークフローの構造を調べる actionlint と、権限や危険な設定を調べる zizmor を推奨する。
どちらも Cargo の依存に加えずに使える。

## 開発環境を整える

| 使う場面 | 推奨するもの | 導入の判断と確認方法 |
| --- | --- | --- |
| 配分ロジックを変更する | [rustup](https://rustup.rs/)、stable Rust、Clippy、rustfmt | [開発者向けの検証手順](../CONTRIBUTING.md)と `cargo fmt --all -- --check` を実行する。 |
| Rust を編集する | [rust-analyzer と rust-src](https://rust-analyzer.github.io/book/installation.html) | エディターで `plan` の呼び出し元と列挙型の参照を辿れることを確認する。 |
| GitHub Actions を変更する | [actionlint](https://github.com/rhysd/actionlint)、[zizmor](https://docs.zizmor.sh/usage/) | 構文や式の検査と権限の検査を両方行う。オフライン検査ではリモート照会を要する監査をカバーしない。 |
| 文書やエージェント設定を変更する | Git、Python 3.11 以上 | [運用ガイド](agent-tooling.md)に従い、文書のリンク、指示の分量、両クライアントの役割とスキルを照合する。 |
| テスト数が増え、失敗の切り分けに時間がかかる | [cargo-nextest](https://nexte.st/) | `cargo nextest run --workspace --all-targets --locked --offline` で同じテストを試す。標準の検証手順は維持する。 |
| 配分の境界条件を洗い出す | [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov) と対象ツールチェーンの LLVM Tools | `cargo llvm-cov --workspace --all-targets --locked --offline` で未通過の分岐を探し、ホストの再割り当てや不正 ID のテストを補う。 |
| 外部 crate を追加する | [cargo-deny](https://embarkstudios.github.io/cargo-deny/)、必要に応じて [cargo-audit](https://rustsec.org/) | 許可するライセンス、取得元、重複バージョン、既知の問題を確認する。アドバイザリの取得とオフラインのテストは分ける。 |

ワークフロー検査はリポジトリのルートで行う。
同名の [別実装の actionlint](https://github.com/kjanat/actionlint) もあるため、検査を共有するときは配布元とバージョンを記録する。

```sh
actionlint -version
actionlint .github/workflows/ci.yml
zizmor --offline .github/workflows/ci.yml
```

## 開発用の依存を準備する

[開発用ワークスペース](../tools/dependencies/Cargo.toml) で次の表のライブラリをテスト用に宣言し、[専用のロックファイル](../tools/dependencies/Cargo.lock)で版を固定する。
配分・保護・経路選択・枠の管理のライブラリがあるルートのワークスペースには外部依存を加えない。
製品で使う GitHub クライアントは、[別のワークスペース](../services/github/Cargo.toml)と[専用のロックファイル](../services/github/Cargo.lock)に分ける。
通常のオフライン検証はこれまでどおりリポジトリのルートで行える。

初回の取得にはネットワークが必要になる。
次は Windows x64 の MSVC 環境で、リポジトリのルートから実行する例である。
別の環境では `rustc -vV` の `host` に合わせる。
Linux では `native-tls` が使う OpenSSL の開発用ヘッダーと `pkg-config` も確認する。

```sh
cargo fetch --locked --manifest-path tools/dependencies/Cargo.toml --target x86_64-pc-windows-msvc
cargo test --manifest-path tools/dependencies/Cargo.toml --locked --offline
cargo clippy --manifest-path tools/dependencies/Cargo.toml --all-targets --locked --offline -- -D warnings
```

GitHub クライアントも、初回の取得の後はオフラインで検証できる。
テストは同じ PC で動く架空の API にだけ送信する。

```sh
cargo fetch --locked --manifest-path services/github/Cargo.toml --target x86_64-pc-windows-msvc
cargo test --manifest-path services/github/Cargo.toml --locked --offline
cargo clippy --manifest-path services/github/Cargo.toml --all-targets --locked --offline -- -D warnings
```

[開発用テスト](../tools/dependencies/tests/development.rs) は合成した入力で引数、JSON、停止処理、物理機の枠共有を検証する。
HTTP リクエストは組み立てるだけで送信しない。
Windows と macOS ではトレイの識別子も作成する。画面表示や実機の操作は別途確認する。

ロックファイルの更新時は、更新した `tools/dependencies` か `services/github` で `cargo audit` と `cargo deny check advisories sources` を実行する。
アドバイザリの取得には通信が必要になる。
カバレッジの準備には `rustup component add llvm-tools --toolchain stable` を使う。

## CI と同じ観点で検証する

[配分テスト](../crates/planner/tests/placement_oracle.rs)は小さな入力で実現可能な割り当てを列挙し、最大件数と配分結果を照合する。
[模擬テスト](../tools/dependencies/tests/simulation.rs)はページ分割した架空の応答や取得失敗、同じ枠への同時要求を再現する。
[経路選択のテスト](../tools/dependencies/tests/selector.rs)は、架空のランナー一覧を JSON から読み取り、経路選択ライブラリに渡す。
いずれも実際のランナーを登録しない。

[公開 CI](../.github/workflows/ci.yml)では次の検査も行う。

| 検査 | 確認内容 |
| --- | --- |
| 依存の監査 | ルート、開発用、GitHub クライアントの 3 か所で `cargo deny` を実行し、既知の問題と許可していない取得元を調べる。 |
| カバレッジ | ルートのワークスペース全体で `cargo llvm-cov` の結果を集計する。数値には合否のしきい値を設けず、未通過の箇所をテスト設計に活用する。 |
| 機密情報の検査 | [Gitleaks](https://github.com/gitleaks/gitleaks) で公開候補を調べる。検出値を伏せ、修正時もログや秘密情報を転記しない。 |

複数の作業ツリーでの同時ビルドは[並列開発の手順](parallel-development.md)で再現する。
この検証にはコミット済みの内容を使う。

## 機能ごとに依存を選ぶ

以下は[設計上の拡張点](architecture.md)に対する候補である。
製品への組み込みや外部連携は導入前に相談し、配分の計算はネットワーク、ファイル、OS の状態から独立させる。

| 機能と導入条件 | 候補 | 最初に確かめること |
| --- | --- | --- |
| 配分テストで組み合わせが増える | まず標準ライブラリで小さな全探索を作る。失敗例の自動縮小が必要なら [proptest](https://docs.rs/proptest/latest/proptest/) をテスト用に検討する。 | 合成した少数のジョブとホストについて総当たりの最適件数と比較する。解が複数あれば件数と互換性を比べ、入力順、物理機の重複、Hosted への切り替えも検査する。 |
| CLI から合成データを入力する | 引数には [clap](https://docs.rs/clap/latest/clap/_derive/_tutorial/index.html)、JSON には [serde](https://serde.rs/derive.html) と [serde_json](https://docs.rs/serde_json/latest/serde_json/) を使う。 | CLI 側で未知の OS や CPU を拒否する。入力の自己申告だけで `Inventory::Trusted` を構築しない。 |
| 信頼された環境から GitHub の空き状況を照会する | 単発の照会では [reqwest](https://docs.rs/reqwest/latest/reqwest/blocking/struct.ClientBuilder.html) の同期クライアントを検討する。 | 接続と処理全体の期限を決め、通信断、古い情報、ページ取得失敗を合成応答で試す。自動選択時に空き状況を確認できないジョブは互換性のある Hosted へ送る。 |
| 常駐プロセスで監視と停止を並行処理する | [Tokio](https://tokio.rs/tokio/topics/shutdown) と [tracing](https://docs.rs/tracing/latest/tracing/attr.instrument.html) を検討する。 | 新規受付を止めた後に実行中の処理を待てることを試す。ログの引数記録は `skip_all` で抑え、必要な集計値だけを選ぶ。 |
| Windows の通知領域と macOS のメニューバーに状態を出す | [tray-icon](https://docs.rs/tray-icon/latest/tray_icon/) を UI 層で試す。 | OS ごとのイベントループと終了処理を実機で検証する。macOS ではメインスレッドでアイコンを作成する。 |

## 製品へ依存を追加する前に確かめること

1. ライブラリと CLI の境界を決める。同じ Cargo ワークスペースに CLI を置くと、別の crate でも [ワークスペース全体のテスト](https://doc.rust-lang.org/cargo/commands/cargo-test.html)に含まれる。
2. 空のキャッシュで検証できるか確認する。外部依存がある場合は [`cargo fetch --locked`](https://doc.rust-lang.org/cargo/commands/cargo-fetch.html) を許可された準備工程に置く案と、依存の同梱を比較する。取得方法とロックファイルの更新を合意してから、各 OS で既存のオフライン検査を再現する。
3. [公開 CI の安全方針](../SECURITY.md)を守る。公開 PR は GitHub-hosted のみで検証し、個人のマシンや管理用の認証情報を使わない。[GitHub の安全な利用ガイド](https://docs.github.com/en/actions/reference/security/secure-use)に沿って権限を最小化し、外部アクションは完全なコミット SHA で固定する。

## 実機連携を評価するとき

[リポジトリのランナー一覧 API](https://docs.github.com/en/rest/actions/self-hosted-runners#list-self-hosted-runners-for-a-repository) は、細粒度のトークンで管理権限の読み取りを要する。
対象を限定した [GitHub App のインストールトークン](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-an-installation-access-token-for-a-github-app)を、信頼された非公開の検証環境でのみ検討する。

一覧の空き表示だけでは実行枠を予約できない。
[GitHub の割り当て条件](https://docs.github.com/en/actions/reference/runners/self-hosted-runners)を踏まえ、同時に到着する二つの PR が Windows と WSL2 を別枠として使ってしまわないか検証する。
選定直後のスリープ、部分停止、全停止も試す。
キュー投入後に再実行する場合は先行ジョブの停止を確認し、処理を二重に走らせない。
