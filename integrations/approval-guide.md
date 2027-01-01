# 承認カード（試用）

Windows上でローカル実行するCodexとClaude Codeのツール承認を、付箋から1件ずつ回答できます。シェル実行、ファイル変更、対応するGitHub MCPのPR作成が対象です。インストーラーはhookを登録しません。使うフォルダごとに手動で有効にします。Node.jsと、通常のインストール先にあるMarkdown Sticky Notesが必要です。

## 有効化

1. 下記の `<インストール先>` と `<対象フォルダ>` を絶対パスに置き換えます。WindowsでもJSON内のパスには `/` を使えます。
2. Codexは対象フォルダの `.codex/hooks.json`、Claude Codeは `.claude/settings.local.json` の `hooks.PermissionRequest` に該当する設定を追加します。旧版のBKSF承認hookがある場合はその項目の `matcher` を置き換えます。他のhookは保持してください。
3. 新しいローカルチャットを開始し、本体の権限モードを対話式にします。Codexでhookのレビューが出たら、この設定のコマンドと参照先を確認してください。

### Codex

```json
{
  "hooks": {
    "PermissionRequest": [
      {
        "matcher": "^(Bash|apply_patch|mcp__codex_apps__github_create_pull_request|mcp__github__create_pull_request)$",
        "hooks": [
          {
            "type": "command",
            "command": "node \"<インストール先>/integrations/approval-live.mjs\" codex \"<対象フォルダ>\" --enable",
            "timeout": 55
          }
        ]
      }
    ]
  }
}
```

### Claude Code

```json
{
  "env": {
    "BKSF_APPROVAL_PRESENTATIONS": "<LOCALAPPDATA>/Markdown Sticky Notes Approvals/presentations"
  },
  "hooks": {
    "PermissionRequest": [
      {
        "matcher": "^(Bash|PowerShell|Edit|Write|mcp__(github|plugin_github_github)__create_pull_request)$",
        "hooks": [
          {
            "type": "command",
            "command": "node",
            "args": ["<インストール先>/integrations/approval-live.mjs", "claude", "<対象フォルダ>", "--enable"],
            "timeout": 55
          }
        ]
      }
    ]
  }
}
```

Claudeの従来の通知付箋も使う場合は、同梱の `integrations/claude-sticky-hook.mjs` を、その通知hookの更新版として使います。従来のファイルをバックアップして同じフォルダ内のスクリプトだけを更新すれば、登録済みのリンクや状態は同じ場所に残ります。更新しない場合、既存の通知付箋も並行して出ることがあります。

## 動作

- カードにシェルコマンド、対象ファイルと変更内容、またはPRのリポジトリ・ブランチ・内容を表示します。Markdownには状態と取得できたチャットリンクを保存します。
- 「今回だけ許可」は、そのカードに対応する1件だけを許可します。「チャットを開いて確認」でチャットを開いてもカードは残ります。
- 約42秒で待ちを終了します。カードを閉じたり期限が過ぎたりした場合は、ホストの通常の承認経路に戻ります。
- 設定したフォルダ以外、対応していないツール、操作内容を付箋上で完全に表示できない要求は本体の承認画面に任せます。
- チャット本文で「この設計でよいですか？」と聞かれた場合、[Codexの返事待ち監視](codex/README.md)または[Claudeの通知hook](claude/README.md)で判断待ち付箋を開けます。回答は付箋のリンクから元チャットで行います。ツールを実行するための「今回だけ許可」は、実際のツール承認に表示されます。
- 無効にするには追加した `PermissionRequest` の項目を削除します。
