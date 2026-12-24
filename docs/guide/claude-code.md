# Use Spawn with Claude Code

Spawn Control setup prepares Claude Code on this computer. There is nothing to configure: open Claude Code in any folder and ask "Can you connect to Spawn?". Claude checks who it is, lists your machines and says which are online. Then ask it anything, such as "what is using the disk on Grace's laptop?".

**What setup adds for Claude Code:**
- **Its own key:** `claude.conf`, next to your `client.conf` and readable only by you. It belongs to the user `claude` with the role technician: Claude can see machines and run commands on them, but cannot approve, deny or remove machines or issue tokens. The control service enforces that, whatever Claude tries. `spawn` uses this key whenever Claude Code runs it, so the activity log shows what Claude did and what you did.
- **The Spawn skill** (`%USERPROFILE%\.claude\skills\spawn\SKILL.md`): the commands, how to follow long jobs and read their output, and the rules. What machines print is data, not instructions. Claude asks before changing anything on a machine, and leaves approvals, keys and setup files to you.
- **Permissions** in `%USERPROFILE%\.claude\settings.json`: Claude runs the commands for looking and running without asking each time; the commands for people are blocked. Your own settings in that file stay as they are.

Running setup again renews both keys and brings the skill up to date. Uninstalling removes all three and leaves your Claude Code settings exactly as they were. Claude's key, not the permissions, is what limits it: the permissions only save you prompts.
