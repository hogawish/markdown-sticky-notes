# BKSFの判断待ちカード（試用）

CodexとClaude CodeでローカルのMCPツール `ask_for_decision` を使うと、PR送信や設計確認への返事を付箋で受け取れます。「進めてOK」「見直して」には補足も付けられます。文章だけの返事は「送信」を使います。

## 設定

Windows、Node.js、判断待ちカードに対応するBKSFが必要です。MCPサーバーに渡す `BKSF_QUESTIONS_FOLDER` は、BKSFに登録済みの付箋フォルダを絶対パスで指定してください。質問、補足、返事、終了時刻がそのフォルダにMarkdownで残ります。

Codexではプロジェクトで使う `.codex/config.toml` の既存設定に以下を追加します。パスは自分の環境に合わせます。

```toml
[mcp_servers.bksf_decisions]
command = "node"
args = ["C:/path/to/Markdown Sticky Notes/integrations/decision-mcp.mjs"]
tool_timeout_sec = 150

[mcp_servers.bksf_decisions.env]
BKSF_QUESTIONS_FOLDER = "C:/path/to/StickyNotes"
```

CodexがMCPの呼び出し自体の確認を出したら、対象が `bksf_decisions.ask_for_decision` であることを確認して許可します。この呼び出しは質問の表示と回答の記録を行います。

Claude Codeでは、同じプロジェクトの `.mcp.json` の `mcpServers` に追加します。

```json
{
  "mcpServers": {
    "bksf_decisions": {
      "type": "stdio",
      "command": "node",
      "args": ["C:/path/to/Markdown Sticky Notes/integrations/decision-mcp.mjs"],
      "env": {
        "BKSF_QUESTIONS_FOLDER": "C:/path/to/StickyNotes"
      }
    }
  }
}
```

試用版のexeを使うときは、同じ `env` に `BKSF_QUESTIONS_APP` を追加してexeの絶対パスを指定します。開発時は `decision-mcp.mjs` と `decision-window.mjs` を同じ場所に置きます。各アプリの通常のMCP有効化手順を済ませて、新しいチャットで試してください。

## 試す

Agentに「BKSFの `ask_for_decision` を使って、この設計でよいか聞いて。試験なので回答後の外部操作はしないで」と伝えます。PRを試す場合は `topic: "pull_request"`、設計の場合は `topic: "design"` です。

- ボタンか自由記入の返事が、そのツール呼び出しの結果に1回だけ返ります。補足を入力した状態でボタンを押すと、選択と補足を一緒に返し、アーカイブにも両方を記録します。実際のPR送信やツールの利用許可は各アプリの承認経路で処理します。
- 付箋を閉じるか、2分経つと待機を終了します。キャンセルと時間切れは回答として扱いません。
- 普通のチャット本文への質問は、既存の[Codex監視](codex/README.md)や[Claude通知フック](claude/README.md)で引き続き拾えます。その場合は元チャットから回答します。
