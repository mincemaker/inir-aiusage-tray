# agent-tray

[English](README.md)

Claude Code、Codex、Antigravity の利用上限を iNiR のバーのトレイから確認できるアプリです。

## 動作環境

Niri と、StatusNotifierItem に対応したトレイのあるバーで動きます。バーは iNiR で動作を確認しています。

ほかに次のものが必要です。

- GTK 4.22 以降と gtk4-layer-shell
- 表示したいエージェントの CLI にログインしておくこと

## インストール

まずリポジトリを clone します。

```sh
git clone https://github.com/mincemaker/inir-aiusage-tray.git
cd inir-aiusage-tray
```

`mise run install` を使うには、mise に加えて Rust 1.93 以降を別途インストールしてください。このリポジトリの `mise.toml` は Rust をインストールしません。Nix を使う場合は [Nix の手順](#nix) を参照してください。

次のコマンドでビルドとインストールをします。

```sh
mise run install
```

実行ファイルを `~/.local/bin/agent-tray` に、サービスのファイルを `~/.config/systemd/user/agent-tray.service` に置き、サービスを有効にして起動します。Niri を systemd 経由で起動していれば、次からはログインしたときに agent-tray も起動します。

更新するときも同じコマンドを実行してください。

## アンインストール

```sh
mise run uninstall
```

サービスを止めて実行ファイルとサービスのファイルを削除します。設定とキャッシュは残るので、要らなければ次のコマンドで消してください。

```sh
rm -rf ~/.config/agent-tray ~/.cache/agent-tray
```

## Nix

```sh
nix build .#default
nix develop
```

flake に入っているのはパッケージと開発用のシェルだけです。home-manager などで使うときは systemd のユーザーサービスを自分で書いてください。

CachyOS のような NixOS 以外の環境では、Nix でビルドした GTK が Vulkan での描画に失敗することがあります。そのときは `GSK_RENDERER=cairo` を設定するか nixGL を使ってください。

## 使い方

トレイのアイコンをクリックするとポップアップが開きます。アイコンをもう一度クリックするか、下の Close ボタンか Escape キーで閉じます。

![agent-tray のポップアップ](assets/popup.png)

ポップアップにはアカウントごとに使用率のバーが並びます。「Session (5h)」が 5 時間の上限、「Weekly (7d)」が週の上限で、リセットまでの時間も一緒に表示されます。

バーの白い部分が使用率です。オレンジの縦線は前回のリセットから次のリセットまでのうち、いまどこまで時間が過ぎたかを示しています。白い部分がこの線より右まで伸びていたら、いまのペースで使い続けるとリセットの前に上限に達します。

Codex のカードには上限を無料でリセットできる残りの回数と、そのうち次に期限が切れるまでの時間も表示されます。

使用率を取得できなかったときは前回の値が薄く表示されたまま、「auth expired」などのエラーが出ます。

上部の「… TOKENS TODAY」は今日使ったトークン数です。横の 📄 を押すと直近 7 日の日別・モデル別の内訳に切り替わり、もう一度押すと戻ります。📄 の左のボタンを押すと、使用率をすぐに取得し直せます。

トレイのアイコンを右クリックすると Refresh と Quit のメニューが出ます。

## 設定

設定ファイルがなければ次の 3 つのアカウントを既定の場所から読み込みます。

| provider | label | config_dir |
|---|---|---|
| claude | Claude | `~/.claude` |
| codex | Codex | `~/.codex` |
| agy | Antigravity | `~/.gemini/antigravity-cli` |

アカウントを増やしたり名前を変えたりしたいときは、`~/.config/agent-tray/config.toml` を作ってください。このファイルがあると既定の 3 つは使われず、ファイルに書いたアカウントだけが表示されます。

```toml
[[accounts]]
provider = "claude"
label = "Main"
plan = "Max 20x"
config_dir = "~/.claude"

[[accounts]]
provider = "codex"
label = "Pro"
config_dir = "~/.codex"

[[accounts]]
provider = "agy"
label = "Ultra"
config_dir = "~/.gemini/antigravity-cli"
```

`provider` には `claude`、`codex`、`agy` のどれかを書きます。`plan` は表示に使うだけなので好きな文字列を書けますし、省いてもかまいません。ほかのキーを書くと起動したときにエラーになります。

カードの見出しの左にエージェントのマークを出したいときは、`~/.config/agent-tray/` に `claude.svg`、`codex.svg`、`agy.svg` を置いてください。マークは各社の商標なので、agent-tray には入れていません。置いていなければエージェントの名前だけが表示されます。

設定を変えたら `systemctl --user restart agent-tray` で再起動すると反映されます。

## データの取得元と保存先

agent-tray はエージェントごとに次の方法で使用率とトークン数を集めます。

- Claude Code は `<config_dir>/.credentials.json` にある OAuth のアクセストークンと、`<config_dir>/projects/` のセッションログを読みます。アクセストークンは `https://api.anthropic.com/api/oauth/usage` にしか送りません
- Codex は `CODEX_HOME` に `config_dir` を指定して `codex app-server` を起動します。`<config_dir>/sessions/` のセッションログも読みます
- Antigravity は `agy usage --json` を実行します。Antigravity のトークン数は「… TOKENS TODAY」にも内訳にも数えません

キャッシュの置き場所は `~/.cache/agent-tray/` です。`XDG_CACHE_HOME` が設定されていれば、その下の `agent-tray/` になります。`state.json` には起動した直後に表示する前回の使用率が、`logs.json` にはセッションログのファイルごとのトークン数が入ります。アクセストークンなどの認証情報は保存しません。

## 開発

設計、取得の間隔、失敗したときの動作、TDD で進めるときのテストリストは [docs/design.md](docs/design.md) にまとめています。

コミットの前に `cargo fmt --check`、`cargo clippy`、`cargo test` を実行する Git の hook を `.githooks/pre-commit` に置いています。次のコマンドで有効にしてください。

```sh
git config core.hooksPath .githooks
```

手元でビルドした agent-tray は次のコマンドで起動します。agent-tray がすでに動いていると、あとから起動したほうは何もせずに終了します。先に `systemctl --user stop agent-tray` でサービスを止めてください。

```sh
mise exec -- cargo run
```

使用率もトークン数も取得せずに表示を確かめたいときは、`--demo` を付けて起動します。agent-tray はファイルに書いたダミーのデータをポップアップに出し、マークは出しません。サービスとは別のアプリとして起動するので、サービスを止める必要はありません。

```sh
mise exec -- cargo run -- --demo
```

このときは `fixtures/demo.toml` のデータを使います。別の状態を確かめたいときは、同じ形のファイルを作り、`--demo` のあとに渡してください。

```sh
mise exec -- cargo run -- --demo path/to/data.toml
```

## クレジット

ポップアップの構成は David Heinemeier Hansson の [Omarchy](https://github.com/omacom/omarchy) にある [agents panel](https://github.com/omacom/omarchy/tree/quattro/shell/plugins/agents) を元にしています。Omarchy は MIT License で公開されています。

agent-tray のコードは Rust で新しく書いたもので、Omarchy のコードは含んでいません。

## ライセンス

MIT License です。詳しくは [LICENSE](LICENSE) を見てください。

`Cargo.toml` と `clippy.toml` の lint の設定は、Morgan Linton の [BeautifulRust](https://github.com/morganlinton/BeautifulRust) を元にしています。こちらも MIT License で、ライセンスの全文は [LICENSE.BeautifulRust](LICENSE.BeautifulRust) にあります。
