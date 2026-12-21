# Screenshots for PR #648 (Agent)

Real non-devui build of `agent` @ 4211f4a4393e43e2cf921fdcbb0a0b22fe58ef0a
(`cargo +1.98.0 build --locked --offline`, no devui feature, devui marker count 0),
binary sha256 693e76f4dcda6a87d2111a7b06328e95e8d0b5497d684373fdf38b5fd4b3d676.
Display 1280x800. The LLM is the scripted local test provider `agentllm` (harness `agent`
branch 4c8fbb50), with a random test key in a private keyring. No real provider or key was used.

- `01-chat-light.png`, `01-chat-dark.png`: Agent sidebar chat with a short conversation
- `02-streaming.png`: a reply mid-stream ("Working…", stop button)
- `03-tool-collapsed.png`: a note_read tool block, collapsed
- `04-tool-expanded.png`: the same note_read block, expanded (arguments and result)
- `05-permission-light.png`, `05-permission-dark.png`: inline permission card for note_edit (Allow once / Decline / Always allow), taken with no grants stored
- `06-session-list.png`: session list with a background chat streaming and a chat waiting on a permission
- `07-model-picker.png`: model picker (whitelist: Agent A, Agent B, No Tools)
- `08-settings-agent.png`, `08-settings-agent-dark.png`: Settings > Agent, endpoints and models (key field empty, "API key: set")
- `08b-settings-agent.png`: models, system prompt
- `08c-settings-agent.png`: system prompt, sessions folder, tools and permissions
- `08d-settings-agent.png`: access mode, save permissions, "Always allowed from chat" grants
- `09-session-markdown.png`: a saved session note opened in the editor (folded `[!tool]- note_read` callout)
