# 承認カード（試用）

Windows上でローカル実行するCodexとClaude CodeのBash／PowerShell承認を、付箋から1件ずつ回答できます。インストーラーはhookを登録しません。使うフォルダごとに手動で有効にします。Node.jsと、通常のインストール先にあるMarkdown Sticky Notesが必要です。

## 有効化

1. 下記の `<インストール先>` と `<対象フォルダ>` を絶対パスに置き換えます。WindowsでもJSON内のパスには `/` を使えます。
2. Codexは対象フォルダの `.codex/hooks.json`、Claude Codeは `.claude/settings.local.json` の `hooks.PermissionRequest` に該当する設定を追加します。既に設定がある場合は、その内容を保持したまま配列に追加します。
3. 新しいローカルチャットを開始し、本体の権限モードを対話式にします。Codexでhookのレビューが出たら、この設定のコマンドと参照先を確認してください。

### Codex

```json
{
  "hooks": {
    "PermissionRequest": [
      {
        "matcher": "Bash",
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
        "matcher": "Bash|PowerShell",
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

- カードに実際のコマンドを表示します。Markdownには状態と取得できたチャットリンクを保存します。コマンドはカード上で確認できます。
- 「今回だけ許可」は、そのカードに対応する1件だけを許可します。「チャットを開いて確認」でチャットを開いてもカードは残ります。
- 約42秒で待ちを終了します。カードを閉じたり期限が過ぎたりした場合は、ホストの通常の承認経路に戻ります。
- 設定したフォルダ以外と、対応していないツールは既存の経路で処理します。
- 無効にするには追加した `PermissionRequest` の項目を削除します。
