# MCP (agent access): notes for users

MCP lets a program you run (an AI agent, through the
`opensidian mcp` bridge or the vault's TCP port) read and, if you allow
it, change one vault. Every new connection is shown in a native dialog
that you answer with Allow or Deny. These notes say what that dialog
can and cannot tell you.

## Connections from 127.0.0.1 may be forwarded

When the TCP port is on (Settings › MCP), the dialog shows the
address the connection came from. A connection from `127.0.0.1` or
`::1` is shown as "local or forwarded through a proxy", because any
forwarder running on this computer connects from loopback too:

- `tailscale serve` pointing at the agent port,
- an SSH tunnel (`ssh -L` or `ssh -R`),
- a reverse proxy or container port mapping.

With one of these set up, a loopback connection can be an agent on
another machine. Press Allow only when you started the agent yourself
just now, wherever it runs. If you forward the port, keep the access
token private and turn the forwarder off when you no longer need it.

## On X11, other programs can answer the dialog

The Allow/Deny dialog is a normal window of your desktop session. On
X11, any program running as your user can read other windows and send
them clicks and key presses, so such a program could press Allow for
you. Wayland keeps windows apart, and other programs cannot click into
the dialog. Use a Wayland session when you turn MCP on for a vault. On X11,
turn it on only when you trust every program running as your user.

## Comments

Comments on notes are Markdown files in the folder `comments` of the
vault, one file per message. An agent that may see a note may also list
and read the comments on it. In Suggest and Edit mode it can add
comments, reply, and change the text of messages it wrote itself.

- An agent cannot change your comments or those of another agent, and it
  cannot resolve, reopen or delete any comment. Only you can.
- The app sets the author of a message from the connection, not from what
  the agent says. An MCP client chooses its own name, so two clients with
  the same name count as the same agent.
- The comment files themselves cannot be read, searched, changed or moved
  with the note tools. Comments on notes you do not share are not shown.
- Commenting never changes the note, so it also works when File recovery
  is off. Changes to notes still need File recovery.
- The author is plain text in the file. Any program that can write to
  your vault can change it.
