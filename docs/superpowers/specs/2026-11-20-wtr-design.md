# wtr 設計書

`wtr` は、ファイルを表示する TUI。状態ファイルを見張り、そこに書かれたファイルを表示する。

Claude Code の作業履歴 (セッションの jsonl) の表示は、段階 2 で作ったが、2026-11-26 に外した (利用者の判断。下の「作業履歴 (外した)」)。

2026-12-01 に、herdr での運用に合わせて直した (段階 3)。herdr では、`wtr` は preview の `stack` の枠ではなく普通の pane で `wtr --state ~/.config/herdr-app/data/wtr/state.json` として動き、terminal-browser も別の普通の pane で動く。`--on-browse` を外し、開く依頼を状態ファイルで受け、開いた結果を `status.json` で返す。

## 意図

- herdr の pane に常駐させ、エージェントの作業を確かめながら指示を出す使い方を支える。herdr の mod の部品では、j/k のスクロール、本物の色付け、同じ画面で nvim を開くことが難しかったので、ターミナルの道具として作り直す
- herdr には依存しない。入力は状態ファイル 1 つで、herdr の中では dotfiles の mod がそれを書く。herdr の外でも、状態ファイルを書けば同じように使える
- ブラウザーは端末で動く terminal-browser を別の pane に常駐させ、エージェントの操作 (playwright-mcp の代わり。別の Chrome の窓が立ち上がらない) と、人が HTML の見た目を確かめることを同じブラウザーで行う (dotfiles Issue #91)。`wtr` は、表示中の HTML をそのブラウザーに開かせる

## 目標

段階 1 (最初の完成):
1. 状態ファイルを見張り、書かれたファイルを表示する。ファイルが書き換わったら出し直す
2. テキストとコード (Markdown を含む) を色付きで、行番号と折り返しつきで出す。JSON は整形してから出す。CSV と TSV は列を揃えた表で出す。画像を出す
3. j/k などでスクロールし、o / O で nvim や専用のツールを同じ画面で開く
4. タブごとに表示の位置を覚える

段階 2:
5. `O` で HTML のファイルを terminal-browser に開かせる (下の「ブラウザーに開かせるとき」)

段階 3 (2026-12-01):
6. テキスト系でないファイル (画像、PDF、Office など) は nvim で開かず、macOS の `open` に渡す
7. 開く依頼を状態ファイルの `open` で受け、開いた結果を `status.json` に書く (tree が `hc keys` でキーを送ったり、子プロセスを見張ったりしなくて済むように)
8. `--on-browse` を外し、`--terminal-browser <cmd>` で terminal-browser の代わりに呼ぶプログラムを受ける

## 目標にしないこと

- git graph。herdr の mod が受け持つ
- gh-dash を開くこと。dotfiles が別に動かす。`wtr` は関わらない
- Claude Code の作業履歴 (道具の呼び出しとユーザーの指示) を出すこと。2026-11-26 に外した (下の「作業履歴 (外した)」)
- ファイルを選ぶ機能 (ファイルの一覧、検索)。選ぶのは状態ファイルを書く側 (herdr の tree など) の受け持ち
- PDF、Office、3MF、KiCad の縮小画像と、圧縮ファイルの中身の一覧。種類と大きさだけを出す
- Markdown の整形 (glow のような表示)。段階 1 ではテキストとして色付けする
- HTML の描画。HTML はコードとして出し、見た目は terminal-browser で見る
- herdr の pane の切り替え。開いた結果は `status.json` で知らせ、どの pane を出すかは状態ファイルを書く側 (dotfiles の tree) が決める
- herdr を知ること。herdr の中で動くブラウザーだけに絞るのは、`--terminal-browser` に渡すラッパー (dotfiles) が受け持つ
- terminal-browser を起動すること。ブラウザーは外 (dotfiles) が常駐させる
- crates.io への公開

## 失敗とみなすこと

- 状態ファイルが変わってから表示が切り替わるまで、目に見えて待たされる
- 数 MB のファイルで、画面が固まる
- nvim などから戻ったあと、画面が崩れたままになる
- 日本語の幅がずれて、列や折り返しが崩れる

## 前提と制約

- Rust で書く。TUI は ratatui
- 動かす環境は macOS (aarch64)。herdr のターミナルは Kitty graphics を表示できる
- dotfiles (nix-darwin + home-manager) から、nix でこのリポジトリをビルドして入れる。nix でビルドできる形 (Cargo.lock を置く) にする
- 色は catppuccin-macchiato に揃える
- アイコンは Nerd Font のマークを使う。固定の文言は英語かマークにし、日本語を使わない
- 同じ画面で開く外のツール: nvim、csvlens、fx。ブラウザーに開かせるのに terminal-browser。どれも dotfiles 側が nix で入れる。csvlens と fx が見つからなければ nvim で開く。nvim が見つからなければ、その旨を出して何もしない。テキスト系でないファイルは macOS の `open` に渡す
- terminal-browser について 2026-11-23 に Herdr.app (herdr-core) で確かめたこと (v0.15.9):
  - 分割しない `terminal-browser open <url>` で、枠の中にページが画像で出て、操作できる
  - Herdr.app のターミナルは `TERM_PROGRAM=ghostty` を名乗るため、terminal-browser は Ghostty 本体を AppleScript で操作しようとし、`ls` や `action` が `Ghostty is not running` で失敗する。`TERM_PROGRAM` を外して呼べば通る。terminal-browser の herdr 連携 (`HERDR_PANE_ID`) は Herdr.app では効かない
  - 同じ端末タブの見分けが効かない (`inCurrentTab: false`) ので、`--browser <key>` で相手を指定する。key は `terminal-browser ls --all --json` で得る
  - `action -- open <url>` は terminal-browser が横取りし、必ず新しいタブを作る。開いた直後は、そのタブに `action` が届かない (読み込みが終わると届く)。`action -- goto <url>` は agent-browser にそのまま渡り、今のタブを開き直す (タブは増えない)
  - `file:///abs/path` の HTML も開ける
  - ページが切り替わるときに画面が点滅する

## 作り方の検討

| 案 | 内容 | 結果 |
|---|---|---|
| **Rust (ratatui)** | syntect で色付け (bat と同じ)、ratatui-image で画像 | **採る**。画像の扱いやすさと、bat と同じ色付けを重く見た |
| Go (bubbletea) | chroma で色付け、glamour で Markdown | 採らない。画像は Kitty graphics を自前で送る必要がある |
| herdr の mod のまま | 組み込みの Editor と TextView | 採らない。部品をコードからスクロールできず、色付けの結果も取り出せない |

テキストとコードの表示:

| 案 | 結果 |
|---|---|
| **syntect で自前に描く** | **採る**。スクロールと位置の記憶を `wtr` が完全に持てる |
| bat を外から呼んで出力を描く | 採らない。幅が変わるたびに呼び直すことになり、行番号と折り返しを持てない |

ブラウザーの扱い:

| 案 | 結果 |
|---|---|
| **枠を分ける** (terminal-browser を別の pane に常駐させ、`wtr` は開かせるだけ) | **採る**。人とエージェントが同じブラウザーを見るので、エージェントのテストの画面もそのまま確かめられる |
| `wtr` の中で開く (nvim と同じく一時停止して terminal-browser を開く) | 採らない。閉じるとブラウザーも終わり、エージェントが使うブラウザーと別物になる |

## 決めたこと

### 起動と入力

- `wtr --state <path>`: 状態ファイルを見張る (herdr の中の使い方。herdr では普通の pane で `wtr --state ~/.config/herdr-app/data/wtr/state.json` として動かす)
- `--terminal-browser <cmd>`: terminal-browser の代わりに呼ぶプログラム (どの起動の形にも付けられる)。省くと `terminal-browser`。`/` を含めばそのパス、含まなければ `PATH` から探す。`wtr` は `<cmd> ls --all --json` と `<cmd> action ...` をこれで呼ぶ。herdr の中では、dotfiles が「環境変数を外し、`ls` の結果を herdr の tty で動くブラウザーだけに絞る」ラッパーを渡す
- `wtr <file>`: そのファイルを表示する (herdr の外の使い方。状態ファイルなしで動く)
- `--on-browse` は 2026-12-01 に外した (herdr の `stack` の枠を切り替えるためのもので、使わなくなった。下の `status.json` の `browsed` が代わり)
- 状態ファイルは JSON。

```json
{ "tab": "<タブを表す文字>", "file": "/abs/path", "open": { "how": "editor", "id": 3 } }
```

- `tab`: この値ごとに、ファイルの表示のスクロール位置を覚える。位置はタブの中でファイルごとに覚え、同じタブで前に見たファイルに戻ったら前の位置から出す。値が変わったら、その値の状態に切り替える。無ければ 1 つの状態だけを持つ
- `file`: ファイルの表示に出すもの。フォルダなら、中に README (`README.md`、`readme.md`、`README.markdown`、`README` の順、大文字と小文字を区別しない) があればそれを出し、なければ表示を変えない
- `open`: 開く依頼 (省ける)。`how` は `editor` (`o` と同じ) か `viewer` (`O` と同じ)、`id` は 0 以上の整数
  - `id` が前に見た値と変わったときだけ、`file` を読み込んで表示を切り替えてから開く。同じ `id` は二度実行しない。`open` が無い書き込みは表示だけで、覚えた `id` は忘れない
  - 起動したときに状態ファイルに既にある `id` は、実行済みとして扱う (起動し直しで勝手に開かない)
  - 開けないときは `status.json` に `failed` を書く: `file` が無い (`no such file`)、フォルダに README が無く表示が別のファイルのまま (`nothing to open`)、読み込みを待つ間に表示が別のファイルに移った、または次の依頼が来た (`superseded`)
  - `how` が `editor` / `viewer` でない、`id` が整数でないなど、型の合わない `open` は、壊れた状態ファイルと同じ扱いにする (直前の内容のまま待つ)
- `session` など、ほかのキーは読まない。作業履歴を出していたころの dotfiles の mod が `session` を書いていても、そのまま動く
- `file` が無い、読めない、壊れているときは、「なし」を表すマークと短い英語 (`no file`) を出す。状態ファイルが壊れている (書きかけ) ときは、直前の内容のまま待つ
- 状態ファイルを書くのは外 (herdr の中では dotfiles の mod)。`wtr` は読むだけ
- 状態ファイルの見張りで動いているときは、開くたびに、状態ファイルと同じフォルダに `status.json` を書く (一時ファイルに書いて rename する)。`wtr <file>` のときは書かない

```json
{ "open": { "id": 3, "phase": "started", "message": "..." } }
```

- `id`: 依頼の `id`。キーで開いたときは `null`
- `phase`:
  - `started`: 同じ端末で TUI のツール (nvim、csvlens、fx) を始めた。`ended`: それが終わり、TUI に戻った
  - `external`: macOS の `open` に渡した (ブラウザーが動いていないときの HTML を含む)
  - `browsed`: terminal-browser に開かせた
  - `failed`: 開けなかった。`message` に理由 (`nvim not found`、`no such file`、terminal-browser の誤りの 1 行目など)
- `message` は `failed` のときだけ書く

### ファイルの表示 (段階 1)

| 種類 | 表示 |
|---|---|
| テキスト、コード、Markdown | syntect で色付け。言語の定義は bat と同じ集まり (`two-face` などで、nix などを含む) を使う。テーマは catppuccin-macchiato (two-face に `CatppuccinMacchiato` として入っている。2026-11-23 に確かめた)。行番号を出し、行末で折り返す (日本語の幅を unicode-width で数える) |
| JSON | 整形してから、コードとして出す。読めなければ元のまま出す |
| CSV、TSV | 列を揃えた表。引用符の中のカンマと改行を正しく扱う。列の数が違う行は、足りないセルを空にする。大きいファイルは先頭の 300 行だけを出し、切ったことを示す |
| 画像 (png、jpg、gif、webp、svg、bmp) | ratatui-image で出す。表示できない形式は、種類と大きさの表示に回す。herdr のターミナルは Kitty graphics を表示するが、問い合わせへの返事が読み終わりの合図より遅れて届き、入力に漏れる。そのため `TERM_PROGRAM=ghostty` のときは Kitty の問い合わせを送らずに Kitty で出す (yazi と同じ判定)。セルの大きさは隠れている間は仮の値になるので、画面の大きさが変わったときに聞き直す (2026-11-20 に確かめた) |
| それ以外 (PDF、Office、3MF、KiCad、圧縮ファイル、NUL を含むファイルなど) | 種類 (拡張子) と大きさだけ |

- 種類の分け方は yazi の標準に揃える。yazi は `file -bL --mime-type` の MIME で分ける (`text/*` はコード、`application/json` と `application/ndjson` は JSON、`image/*` は画像、それ以外は種類と大きさ)。これに従い、UTF-8 でないテキスト (Shift_JIS、Latin-1) と BOM 付き UTF-16 はテキストとして出し (UTF-16 は文字に直す)、拡張子の無い JSON は JSON として出す。上の表が名指しする CSV、TSV、KiCad は、`file(1)` の判定より上の表を優先する。YAML はコードとして出す。jsonl は JSON として色付けする (2026-11-20 に yazi の標準の設定と `file(1)` の結果を確かめた)
- 大きなファイル: 色付けは画面に見える範囲まで先に行い、残りは後回しにする。一定の大きさ (作る人が決める。目安 数 MB) を超えたら色なしで出す
- 見出しの段 (種類のマークとファイル名) は出さない。wtr はプレビューを出すことだけを受け持つ。知らせ (`nvim not found` など) は、あるときだけ 1 行目の右端に、文字の幅だけ重ねて出す (左の中身は隠さない)。次のキーか、3 秒経ったら消す。tree の仕様によっては見出しを戻すので、コードはコメントアウトで残す (Issue #1、2026-11-24 の判断)
- ファイルが書き換わったら出し直す。スクロールの位置はできるだけ保つ

### 作業履歴 (外した)

- 段階 2 で、状態ファイルの `session` (と `--session`) に書かれた Claude Code の jsonl を読み、道具の呼び出しとユーザーの指示を 1 行ずつ並べる作業履歴を作った (PR #3、#6、#8)。`Tab` でファイルの表示と切り替え、展開で道具ごとの中身 (Edit は delta の差分) を出し、知らない記録の種類を `wtr scan-records` で数えた
- 2026-11-26 に、利用者の判断で外した。`wtr` はファイルの表示だけを受け持つ。外したもの: `session` と `--session`、jsonl の追従、作業履歴の一覧と展開、Edit の差分 (delta と ansi-to-tui)、会話の巻き戻しの扱い、`Tab`、`wtr scan-records`、`--icon-width` (作業履歴の行のマークの幅にだけ効いていた)
- 決めていた中身 (記録の種類の表、状態の決め方、巻き戻しの決まりなど) は、git の履歴のこの設計書 (PR #8 のマージの時点) にある

### ファイルの表示のキー

| キー | 動き |
|---|---|
| `j` / `k`、`↓` / `↑` | 1 行ずつスクロール |
| `ctrl-d` / `ctrl-u` | 半画面ずつ |
| `gg` / `G` | 先頭 / 末尾 |
| `o` / `Enter` | テキスト系は nvim で開く。それ以外は `open` に渡す |
| `O` | 専用のツールで開く。下の「外のツールを開く」の表のとおり |
| `q` / `ctrl-c` | 終了 |

### 隠れている間

- herdr では、`wtr` の pane が隠れることがある (別のタブを出す、枠を畳む)。隠れている間も `wtr` のプロセスは動き続ける (2026-11-20 の試作で確かめた)。状態ファイルとファイルの読み込みは続け、表示に戻ったときに最新になっているようにする
- herdr のターミナルのプロセスは窓ではなく herdr-core (hc) が持ち、窓を閉じても動き続ける。どこにも表示していない hc のターミナルでもプロセスが止まらないことを、2026-11-20 に確かめた。表示に戻ったら描き直す
- 画面の大きさが変わったとき (表示に戻ったときを含む) は、画像も含めて描き直す (設計者の判断)

### 外のツールを開く

開き先 (テキスト系は、種類の分け方でテキスト、コード、Markdown、CSV、TSV、JSON、HTML になるもの):

| 種類 | `o` / `Enter` (`editor`) | `O` (`viewer`) |
|---|---|---|
| テキスト、コード、Markdown | nvim | nvim |
| CSV | nvim | csvlens (無ければ nvim) |
| TSV | nvim | `csvlens -t` (無ければ nvim) |
| JSON | nvim | fx (無ければ nvim) |
| HTML | nvim | terminal-browser (下の「ブラウザーに開かせるとき」)。ブラウザーが 1 つも動いていなければ `open` |
| 画像、PDF、Office、その他 (種類と大きさだけを出しているもの) | `open` | `open` |

- TUI のツール (nvim、csvlens、fx) を開くときは TUI を一時停止し (画面を元に戻して)、同じターミナルでツールを動かす。ツールが終わったら TUI に戻り、画面を描き直す
- 作業ディレクトリは、ファイルのあるリポジトリの根 (分かれば)、無ければファイルのフォルダ
- `open <path>` は TUI を止めずに渡し、終わりを待たない (子は裏で回収する)
- 表示中のファイルが消えている (`no file` を出している) ときは開かず、`no such file` を知らせる

ブラウザーに開かせるとき (TUI は止めない):

- 呼ぶのは `--terminal-browser` のプログラム (省くと `terminal-browser`)。以下の `terminal-browser` はそれを指す
- `TERM_PROGRAM` を外して `terminal-browser ls --all --json` で動いているブラウザーを探し、`wtr` 専用のタブ 1 つにページを開く。ローカルのファイルは `file:///abs/path` にする
  - 専用のタブを分けるのは、エージェントがテストに使うタブを上書きしないため (人とエージェントが同じブラウザーを使うので、アクティブなタブを開き直すと互いのページを消し合う。2026-11-23 の判断)
  - 初回は `terminal-browser action --browser <key> -- open <url>` で新しいタブを作り、返事の `openedTab` (tab id) をブラウザーの key と組で覚える
  - 2 回目からは `terminal-browser action --browser <key> --tab <id> --follow -- goto <url>` で、そのタブだけを開き直す。`O` を何度押してもタブは増えない。`--follow` が無いと、裏のタブを開き直すだけで、ブラウザーには前に出ているタブ (エージェントのタブなど) が出たままになる (コードで確かめた)。`--tab <id> --follow -- goto <url>` で裏のタブが前に出て開き直されることを、2026-11-23 に Herdr.app で確かめた
  - 呼んだあとに `terminal-browser action --browser <key> done` を呼び、ブラウザーに出る「エージェントが操作中」の印を消す (`action` は誰が呼んでもその印を出すため)
  - エージェントとの取り合い: agent-browser の操作の相手はブラウザーごとに 1 つで、`--tab` を付けない `action` は前に出ているタブに効く。`wtr` が `--follow` で自分のタブを前に出すと、そのあとエージェントが `--tab` なしで操作したとき、`wtr` のタブを触る。そのため、エージェントは自分のタブを `--tab` で指定する決まりにする (エージェントに教える skill に書く。dotfiles Issue #91 の受け持ち)
  - 覚えたタブが `ls` に無い (閉じられた)、またはブラウザーの key が変わったときは、初回と同じく作り直す
  - 覚えるのはプロセスの中だけ (`wtr` を起動し直したら、新しいタブを作る)
  - 専用のタブは状態ファイルの `tab` の値ごとに 1 つ持つ (タブごとの表示の位置と同じ考え方。2026-11-23 の判断)。`tab` の値が変わったら、その値のブラウザーのタブがあれば前に出す (`--follow` は `--` のあとに命令が要るので、ページを変えない命令 `get url` を添える) (ブラウザーを見ている最中にページが変わってよい)。無ければ何もしない (`O` を押したときに作る)
- ブラウザーが 1 つも動いていない (`ls` の `browsers` が空、またはプログラムが見つからない) ときは、`open <path>` に渡す (`status.json` は `external`)。複数あるときは最初の 1 つにする (設計者の判断)。`ls` や `action` が失敗したときは `failed` にし、誤りの 1 行目を知らせる
- 開かせたら `status.json` に `browsed` を書く。どの pane を前に出すかは、それを読んだ dotfiles が決める
- terminal-browser の呼び方 (`TERM_PROGRAM` の外し方、相手の選び方) は版で変わりうるので、1 か所にまとめる

### 見た目

- 色は catppuccin-macchiato。syntect のテーマと表の色をこれに揃える
- アイコンと固定の文言は上の決まりのとおり (Nerd Font のマークと英語)

## 作る人に任せること

- crate の構成、ファイルの分け方
- 状態ファイルの見張り方 (notify などで見張る、まとめて受ける間隔)
- 大きなファイルの色付けを後回しにする方法と、色なしに切り替える大きさ
- 折り返しと行番号の描き方
- 試験。状態ファイルの読み取り、種類の分け方、CSV の読み取りは、単体の試験で確かめる
