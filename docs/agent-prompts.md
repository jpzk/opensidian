# Saved prompts for the Agent

A prompt you use often can be a note in the vault folder `agent/prompts`:

    agent/prompts/summarize.md

Type `/` in the Agent's prompt box to see the list, or type `/summarize`
and send. The Agent gets the text of the note as your message. Anything
you type after the name is added below it, so

    /summarize [[Projects/Plan.md]]

sends the text of `summarize.md`, an empty line and `[[Projects/Plan.md]]`.
The chat shows the whole text that was sent.

- The name is the file name without `.md`. It must be one word, so write
  `weekly-review.md`, not `weekly review.md`. Upper and lower case do not
  matter.
- Only notes directly in `agent/prompts` count, not notes in its
  subfolders. The folder is the same in every vault, also when the sessions
  folder is another one.
- Frontmatter is not sent. A note can be up to 64 KB.
- A `/word` with no such note is sent as you typed it.
- A saved prompt is an ordinary message. It cannot allow a tool, change the
  permission mode or call another saved prompt.

If you share or sync the vault, others can change these notes. Read what
the chat shows after you send one.
