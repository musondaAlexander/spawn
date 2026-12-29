# See and control a computer's screen

See the screen of a computer you support while you talk to the person there, and use its mouse and keyboard if they allow it. It works for Windows computers with Spawn 0.6 or later.

1. Open the computer in the dashboard and choose *View screen*.
2. **The person there decides.** Their Spawn window asks: *Only look*, *Allow control* or *Decline*. They have one minute.
3. The screen appears in your browser. With control, click the picture and work as if you were there. Turn off *Use mouse and keyboard* to only look.

While you see their screen, a bar at the top of it says so, with your name. *Stop* on that bar ends it at once.

## On the page
- **Typing:** letters arrive as you type them, also when your keyboard has another layout than theirs. Ctrl+Alt+Home takes the keyboard back to your own page.
- **Full screen** also sends the Windows key and Alt+Tab, in browsers that allow it (Edge and Chrome).
- **Monitor** appears when the computer has more than one.
- **Files:** drop them on the picture to send them. They land in *Spawn Files* there. [More about files](files.md)
- Ctrl+Alt+Del cannot be sent. Copying text between the two computers is not possible yet.

## Without asking
For a server, or any computer where nobody sits to answer, one person can be allowed for good. Do this once, at that computer, before you need it:

1. Open the Spawn window there. The person must have access already.
2. Beside their name, choose *Allow without asking*, then *Stop asking*. Windows asks for an administrator if you are not one.

You can also tick it on the question itself, when you accept them or show them your screen.

- They can then see and control the screen at any time. The bar still appears, and each time is in the audit log.
- It is for that one control machine only. If it is a **server**, it covers everyone who works through that server.
- *Ask every time again* takes it back at once. Anyone at the computer can do that; it needs no administrator. *End access* takes it back too, and whoever is let in again is asked for again.
- Running commands and moving files never asked each time: access is enough for those.
- To sign in at the lock screen you still need a Windows password for that computer. Try this once while somebody is there, because the lock screen is little tested (see below).

## What to know
- The picture goes straight from computer to computer where the networks allow it, and through a relay where they do not. It is encrypted either way, and never saved.
- Administrator prompts and the lock screen are meant to appear too, but this part is new and little tested. If the picture stops there, ask the person to answer the prompt or sign in.
- One person at a time can see a screen.
- Only people who may run commands can ask. Claude and the assistant cannot.
- The audit log records who asked, whether it was allowed, with or without control, and for how long. It does not record what was seen or typed.
- Some protected videos and windows appear black. Their programs ask Windows for that.
- An N edition of Windows needs Microsoft's Media Feature Pack.
