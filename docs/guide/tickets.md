# Tickets

People can ask for help from their own computer, and you answer from the dashboard.

## Ask for help

On the computer, open *Spawn* from the Start menu and choose **Ask for help**. Write what happens and choose *Send*. On Linux:

```sh
sudo spawn-agent help-me "Nothing prints since this morning"
```

Anyone who is signed in at the computer can ask, and sees this computer's last requests. Do not write passwords.

It goes to one place, so nobody waits for an answer from the wrong people:

1. the [server](server.md) the computer joined,
2. otherwise the controller whose setup file it was set up with,
3. otherwise a controller that someone there accepted.

If nobody has access to the computer yet, there is nobody to ask. Read out the code first.

When you answer, the button in their window turns into *Read the answer*. They write back in the same place, or choose *Solved*.

## Answer

*Tickets* in the dashboard shows who is waiting, the longest first, and the number in the menu is how many are open. Open one to read it, answer, or go to the computer.

- Whoever answers first is working on it. *I am working on this* takes it over from a colleague.
- *Close ticket* ends it. If the person writes again, that is a new ticket.
- On a server, everybody whose controller is approved sees every ticket.

In a terminal: `spawn ticket ls`, `show`, `reply` and `close`. You can also ask Claude Code "are there any tickets?". It reads them, looks into the problem, and shows you its answer before it sends it.

Administrators and technicians can work with tickets. Viewers cannot see them, because people write about private things. Who opened, took, answered and closed a ticket is recorded, without what was written.

## Before you use it

Both sides need Spawn 0.3 or newer. Update your controller or server, then run the newest [client setup](install.md) on the computers. Who has access stays as it is.
