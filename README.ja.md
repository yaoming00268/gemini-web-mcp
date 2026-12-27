# gemini-web-mcp

[English](README.md) | [简体中文](README.zh-CN.md) | **日本語** | [한국어](README.ko.md)

**Rust + ピュア SVG ベクターコンソール + 組み込み Edge WebView2 ブラウザ** で構築された、Gemini Web 版向け MCP ブリッジです。AI エージェントが分割したサブタスクを **Gemini Web タスクモード**（`https://gemini.google.com/app`）へ並列投入でき、人間らしい入力リズム、コンテキスト保持とクラッシュ防止用のリモートチャット削除制御、ファイル添付、Google Drive 成果物回収をサポートします。

> **対応環境と注意事項**: 組み込み WebView2 は現在 **Windows 10/11 (x64)** を対象としています。実際の組み込みブラウザと人間らしい入力ペースにより自動化痕跡を減らせますが、サードパーティのアカウント規約に対するリスクゼロを保証するものではありません。ログイン・二段階認証・CAPTCHA は常に手動で行います。

## 主な機能

1. **Gemini Web タスクモード・モデル選択・高速ペースト入力**
   - `typing.rs`: デフォルト `paste`（ベジェ移動 + `ClipboardEvent('paste')` 送信、約 1 秒）を採用しつつ、任意の `natural` / `fast` / `careful` 入力リズム（IME 分割・誤打鍵修正）も利用可能。
   - `humanizer.rs`: コードブロック・インラインコード・URL を保持したままプロンプトを自然化する `none` / `light` / `natural` モード。
   - 上位モデル優先の `model` ルーティング（デフォルト `auto_high`：フロントエンド/UI/SVG は `neon` → `Neon High`/`氖 高`、バックエンド/Rust/システムは `helium` → `Helium High`/`氦 高`、汎用は `highest`、`auto` は現行モデル維持）および `task`（「对话 | 任务」トグル、サイドバー `/agent` とは独立）・`agent`・`deep_research`・`canvas`・`thinking`・`pro`・`flash`・`fast`・`default` の自動切替に対応。
   - **Gemini Web スキル（`@skill_name`）＆カスタム Web MCP**：`skills: [...]` による非破壊メンション呼び出し、`gemini_list_skills` / `gemini_create_skill`（`?skillEditor` またはアップロード）/ `gemini_delete_skill`、カスタム HTTPS MCP アプリ管理（`gemini_list_web_mcps` / `gemini_add_web_mcp` / `gemini_remove_web_mcp`、シークレットはログ・応答に非出力）、および `gemini_probe_dom(url=...)` に対応。
   - 出力取得は通常の表示 DOM（コードフェンス復元）と正規の Google Drive エクスポートのみを使用します。
2. **並列 DAG 実行 & クラッシュ防止のクリーンアップ**
   - `depends_on` 依存関係（循環検出・上流出力注入対応）と同時実行スロット制限（デフォルト `6`、範囲 `1–12`、起動ジッター付き）。
   - **削除前の永続保存**: 成果物をローカル保存し SHA-256 を検証してからリモート会話を削除します。
   - **会話ごとの保持方針はエージェントが決定**: `keep_context: false`（デフォルト）は回収後に即削除してブラウザ肥大化を防ぎ、`keep_context: true` はライブ `gemini_url` を残して `gemini_send_followup` で継続できます。`gemini_set_context_policy` / `gemini_delete_conversation` でいつでも変更可能です。
3. **組み込み Edge WebView2 ブラウザ（デフォルトはヘッドレス常駐）**
   - Playwright・Selenium・`--enable-automation`・ヘッドレス Chrome は不使用。
   - 共有の永続 WebView2 プロファイルで Google ログイン・2FA・CAPTCHA 対応や各会話リンクの確認が可能。
   - エージェントは GUI を開かずにバックグラウンド `daemon` 経由で操作でき、ベクターコンソール（`gui` / `cli show`）は必要なときだけ表示します（`X` を押すとバックグラウンドへ隠れます）。
4. **ピュア SVG ベクターコンソール GUI**
   - 外部 CDN やビットマップに依存せず、インタラクティブな DAG、同時実行/回収ゲージ、打鍵間隔波形とベジェ軌跡プロット、会話プールカード、自然化プレビュー、Google Drive 回収パネル、設定・MCP スニペットを備えています。
5. **添付ファイル・Google Drive 回収・軽量 API**
   - ローカルファイル（`--attach`）、画像（`--image`）、WebView2 経由で取得した Drive ファイル（`--drive-file`）、Drive リンク（`--drive-link`）に対応。まず `ClipboardEvent('paste')` を試し、未反映時は `DragEvent('drop')` → `<input type="file">` の順で自動フォールバックします。
   - Gemini の応答内の任意の位置にある Google Drive / Docs リンク（素の URL、空白なしの CJK 文中、Markdown リンク、`<a href>`、`google.com/url?q=` リダイレクト、open shadow DOM）を抽出し、エクスポート不可のフォルダリンクは自動スキップします。
   - `drive.rs` はローカルの `gdrive` CLI（読み取り専用優先、`empty-trash` 不使用）をラップし、グローバル/TUN プロキシなしで子プロセスにのみ `drive.proxy` を注入可能。明示的な Drive/Docs URL・ID は組み込み WebView2 セッションから直接エクスポート（`fetch_drive_via_webview`）することもできます。
   - `gemini_health`、`gemini_list_conversations`（デフォルト `limit=20`）および主要更新系エンドポイントは**デフォルトで要約のみ**返却し、`wait` はデフォルト **240s**（既定上限 **300s**、最大 **600s**）で完了時に即座に返却、`progressToken` 指定時は MCP `notifications/progress` を送信し、実測 `waited_secs`・`timeout_cap_secs`・`next_action`・`fallback` を返します。
   - 性能・メモリ最適化: 非表示 WebView2 タブの GPU 描画停止（`put_IsVisible(false)`）、非表示時のコンソール JSON 配信停止、`__drive__` タブの回収後自動クローズ、`state.json` のコンパクト JSON 化と変更時のみ保存、適応的ポーリング間隔、ターン別成果物（`<conv_id>_t<N>.md`）、非 Docs `/file/d/` の WebView2 ネイティブダウンロードとエラーページ検出に対応。

## インストール方法

### 1. 前提条件

- **Windows 10/11 (x64)**
- **Microsoft Edge WebView2 Runtime**（Windows 11 および多くの Windows 10 に標準搭載）
- **Rust ツールチェーン（stable）**: [rustup.rs](https://rustup.rs/) から導入
- **Visual Studio Build Tools**（**C++ によるデスクトップ開発** ワークロードを含む）
- *（任意）* フォルダ一覧・タグ検索を使う場合は **`gdrive` CLI** を `PATH` に配置（または `drive.gdrive_bin` で指定）

### 2. クローンとビルド

```powershell
git clone https://github.com/yaoming00268/gemini-web-mcp.git
cd gemini-web-mcp
cargo build --release
```

生成される実行ファイル:

```text
target\release\gemini-web-mcp.exe
```

*（任意）* Cargo の `bin` ディレクトリへインストール:

```powershell
cargo install --path . --locked
```

### 3. テストとチェック *（任意）*

```powershell
cargo test --no-fail-fast
cargo clippy --all-targets -- -D warnings
```

### 4. ローカル Skill バンドルのインストール *（任意）*

```powershell
.\target\release\gemini-web-mcp.exe cli install-skill
# 任意のインストール先を指定する場合:
.\target\release\gemini-web-mcp.exe cli install-skill --target "$env:USERPROFILE\.gemini\config\skills\gemini-web-worker"
```

`skills/gemini-web-worker/` がコピーされ、`scripts/gwm.ps1` 用の `bin-path.txt` が自動生成されます。

### 5. MCP サーバー登録

MCP クライアントの設定ファイルに以下を追加します（パスは実際の環境に合わせて変更してください）:

```json
{
  "mcpServers": {
    "gemini-web-mcp": {
      "command": "C:\\path\\to\\gemini-web-mcp\\target\\release\\gemini-web-mcp.exe",
      "args": ["mcp"]
    }
  }
}
```

初回ツール呼び出し時に隠しバックグラウンド daemon を自動起動したくない場合は `"args": ["mcp", "--no-autostart"]` を指定してください。

### 6. 初回 Google ログイン

```powershell
.\target\release\gemini-web-mcp.exe gui
```

組み込みブラウザで `https://gemini.google.com/app` に手動ログインします。ウィンドウを閉じる（`X`）とバックグラウンドに隠れて動作し続け、以降の MCP/CLI 呼び出しはウィンドウなしで完結します。

### 7. 任意設定（`config.json`）

初回起動時に `%LOCALAPPDATA%\gemini-web-mcp\config.json` が作成されます（テンプレートは [config.example.json](config.example.json)）。`gdrive` 子プロセスにだけプロキシを注入する場合:

```json
{
  "drive": {
    "enabled": true,
    "gdrive_bin": "gdrive",
    "proxy": "http://127.0.0.1:8086",
    "default_export_format": "md"
  }
}
```

## クイックスタート（CLI）

```powershell
# バックグラウンド daemon（MCP/CLI 呼び出し時に自動起動）
.\target\release\gemini-web-mcp.exe daemon

# 必要に応じた GUI 表示 / 非表示 / 完全終了
.\target\release\gemini-web-mcp.exe gui
.\target\release\gemini-web-mcp.exe cli show
.\target\release\gemini-web-mcp.exe cli hide
.\target\release\gemini-web-mcp.exe cli shutdown

# 要約ステータス・会話一覧（--conversations / --events N / --config / --full / --details 対応）
.\target\release\gemini-web-mcp.exe cli status
.\target\release\gemini-web-mcp.exe cli list
.\target\release\gemini-web-mcp.exe cli list --details

# 自然化と打鍵ペースのドライラン
.\target\release\gemini-web-mcp.exe cli preview --prompt "アーキテクチャのトレードオフを整理" --humanize light --typing natural

# ファイル・画像・Drive ファイル・Drive リンク付きでタスクモード投入
.\target\release\gemini-web-mcp.exe cli submit --mode task `
  --attach .\notes.md `
  --image .\diagram.png `
  --drive-file "https://docs.google.com/document/d/<FILE_ID>/edit" `
  --drive-link "https://drive.google.com/file/d/<FILE_ID>/view" `
  --wait --prompt "添付資料を要約し、主要なリスクを挙げてください"

# マルチターン会話（保持 -> 追記 -> 方針切替 -> 削除）
.\target\release\gemini-web-mcp.exe cli submit --title "設計" --mode task --keep-context --wait --prompt "モジュール境界を起草"
.\target\release\gemini-web-mcp.exe cli send <conv_id> --wait --prompt "エラー処理方針を展開"
.\target\release\gemini-web-mcp.exe cli policy <conv_id> --keep false
.\target\release\gemini-web-mcp.exe cli delete <conv_id>

# 並列 DAG バッチ
.\target\release\gemini-web-mcp.exe cli batch --file subtasks.json --wait

# Google Drive からの大容量出力回収
.\target\release\gemini-web-mcp.exe cli drive-collect --tag GWM-<subtask_id> --format md
.\target\release\gemini-web-mcp.exe cli drive-collect --file "https://docs.google.com/document/d/<FILE_ID>/edit" --format txt

# タブ表示・DOM セレクタ診断
.\target\release\gemini-web-mcp.exe cli open <conv_id>
.\target\release\gemini-web-mcp.exe cli probe
```

## MCP ツール一覧（17 個）

| ツール | 説明 |
| --- | --- |
| `gemini_health` | daemon・ログイン・スロット・最新 DOM 診断・Drive 状態（デフォルト要約。`include_conversations` / `events_limit` / `include_config` / `full` 対応） |
| `gemini_list_modes` | 対応モード・自然化レベル・打鍵プリセット一覧 |
| `gemini_preview_humanize` | 自然化・打鍵テレメトリのドライラン |
| `gemini_submit_subtask` | 単一サブタスク投入（`task_mode`、`keep_context`、`drive_output`、`attachments`、`wait`） |
| `gemini_batch_dispatch` | 並列 DAG バッチ投入（`parent_task_id`、`subtasks[]`、`wait_all`） |
| `gemini_list_conversations` | 会話の要約一覧（`parent_task_id`、`state`、`include_details` 対応） |
| `gemini_get_conversation` | 会話詳細の取得（ページング・テレメトリ対応） |
| `gemini_wait_for_conversation` | 単一会話またはバッチの完了待機 |
| `gemini_send_followup` | 保持中の会話へ継続送信 |
| `gemini_collect_result` | ローカル回収と SHA-256 バックアップを強制実行 |
| `gemini_set_context_policy` | `keep_context` / `auto_delete_on_collect` を切替 |
| `gemini_delete_conversation` | リモート会話削除（ローカル記録削除も任意指定可） |
| `gemini_focus_conversation` | GUI で会話タブまたは `__login__` にフォーカス |
| `gemini_probe_dom` | DOM セレクタ・ログイン/CAPTCHA/レート制限診断 |
| `gemini_drive_list` | `gdrive` CLI による読み取り専用一覧・検索 |
| `gemini_drive_collect` | Drive/Docs 成果物回収（WebView2 直接取得または `gdrive` CLI） |
| `gemini_update_config` | 実行時設定の参照・更新 |

## アップデートとアンインストール

**アップデート**（exe のロックを避けるため先に daemon を停止します）:

```powershell
.\target\release\gemini-web-mcp.exe cli shutdown
git pull
cargo build --release
.\target\release\gemini-web-mcp.exe cli install-skill
```

**アンインストール**:

1. daemon 停止: `.\target\release\gemini-web-mcp.exe cli shutdown`
2. MCP クライアント設定から `gemini-web-mcp` を削除。
3. 必要に応じて `%LOCALAPPDATA%\gemini-web-mcp\`（設定・ログインプロファイル・状態・成果物）およびスキルフォルダ（`%USERPROFILE%\.gemini\config\skills\gemini-web-worker`）を削除。

## ライセンス

[MIT](LICENSE)
