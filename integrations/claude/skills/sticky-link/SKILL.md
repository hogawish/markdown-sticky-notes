---
name: sticky-link
description: Register the current Claude Desktop Code chat with Markdown Sticky Notes when its startup hook asks.
---

The current Claude Code session ID is `${CLAUDE_SESSION_ID}`.

1. Use Desktop's `get_session` tool to get the official link for **this chat**. Proceed only if the result identifies the current chat and the session ID above was expanded. Leave registration alone if the tool is unavailable or the result is ambiguous.
2. Run the Node executable and registration script supplied by the Sticky Notes startup hook. Pass the expanded session ID and official link as the first two arguments, quoted for the current shell. If the tool returns the current chat title, pass it as the third argument. Use the exact link returned by the tool. An existing registration takes precedence.
3. Continue the user's request. Keep the session ID and link out of the reply.
