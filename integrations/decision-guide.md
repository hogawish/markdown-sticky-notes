# BKSFの判断待ちカード（試用）

Codex・Claude Code・Antigravity Appで設定できるローカルのMCPツール `ask_for_decision` です。判断が必要な質問への返事を付箋で受け取れます。指定した選択肢や既定の「進めてOK」「見直して」には、補足も付けられます。文章だけの返事は「送信」を使います。

## 設定

Windows、Node.js、判断待ちカードに対応するBKSFが必要です。MCPサーバーに渡す `BKSF_QUESTIONS_FOLDER` は、BKSFに登録済みの付箋フォルダを絶対パスで指定してください。質問、補足、返事、終了時刻がそのフォルダにMarkdownで残ります。

Codexではプロジェクトで使う `.codex/config.toml` の既存設定に以下を追加します。パスは自分の環境に合わせます。

```toml
[mcp_servers.bksf_decisions]
command = "node"
args = ["C:/path/to/Markdown Sticky Notes/integrations/decision-mcp.mjs"]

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

Antigravity Appでは、MCP Serversの **Copy Config File Path** で確認した `mcp_config.json` の `mcpServers` に、上の例の `bksf_decisions` を追加します。Antigravity側では `"type": "stdio"` の行は省略します。Windowsで `node` が見つからない場合は `command` に `node.exe` の絶対パスを指定します。

試用版のexeを使うときは、同じ `env` に `BKSF_QUESTIONS_APP` を追加してexeの絶対パスを指定します。開発時は `decision-mcp.mjs` と `decision-window.mjs` を同じ場所に置きます。各アプリの通常のMCP有効化手順を済ませて、新しいチャットで試してください。

## 試す

Agentに「BKSFの `ask_for_decision` を使って、この設計でよいか聞いて。試験なので回答後の外部操作はしないで」と伝えます。`topic` は省略できます。PRと設計は `"pull_request"` と `"design"` を渡すと専用の見出しになります。

選択肢を付ける例です。

```json
{
  "question": "作業日をどちらにしますか？",
  "options": ["月曜", "金曜"]
}
```

ボタンを押すと、回答に選択肢のラベル `option` と0から数えた位置 `option_index` が入ります。選択肢と回答はMarkdownの記録にも残ります。

- ボタンか自由記入の返事が、そのツール呼び出しの結果に1回だけ返ります。補足を入力した状態でボタンを押すと、選択と補足を一緒に返し、アーカイブにも両方を記録します。実際のPR送信やツールの利用許可は各アプリの承認経路で処理します。
- 付箋はBKSFのタイマーでは閉じません。自分で閉じるか、呼び出し元がキャンセル・切断すると、回答なしで終了します。呼び出し元の制限時間は引き続き適用されます。以前のCodex設定例の `tool_timeout_sec = 150` を使用している場合は、その値が呼び出し期限になります。
- 普通のチャット本文への質問は、既存の[Codex監視](codex/README.md)や[Claude通知フック](claude/README.md)で引き続き拾えます。その場合は元チャットから回答します。
