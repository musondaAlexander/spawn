# Move files between computers

Send files to a computer you support and fetch files from it, by drag and drop. It works for Windows and Linux computers with Spawn 0.6.1 or later on both sides.

## From your dashboard
1. Open the computer and choose *Files*.
2. Drop files or whole folders on the green area, or use *Choose files*. They go to the folder that is open below it, at first **Spawn Files**.
3. To fetch a file, choose it in the list. In Edge and Chrome you can also drag it from the list to your desktop.

You can open other folders and drives of that computer too. While you see its screen, drop files on the picture: they go to Spawn Files.

## From the other computer
On Windows, drop files or folders anywhere on the Spawn window, or open *Files* there first. They are copied to **Spawn Files**, and support fetches them on the *Files* page. *Open folder* shows what support has sent.

| System | Spawn Files |
|---|---|
| Windows | `C:\Users\Public\Spawn Files` |
| Linux | `/srv/spawn-files` |

On Windows, everyone who uses that computer can open this folder. Delete what is no longer needed.

## What to know
- **Nothing is replaced.** If there is a `report.pdf` already, the new one is called `report (1).pdf`.
- **A file is there completely or not at all.** Its SHA-256 is checked when it arrives. If a transfer is cut off, what came is deleted and you send it again; it does not continue where it stopped.
- Files go encrypted from computer to computer, directly where the networks allow it and through a relay where they do not. Neither Spawn Control nor a relay keeps them.
- **Who can:** everyone who may run commands on that computer. The person there is not asked for each file, because a command could move the same files. Claude and the assistant cannot use this page.
- The audit log records who looked into which folder, each file with its size and SHA-256, and whether it arrived. It does not record what is in it.
- Spawn's own folders with keys and settings are closed.
- A folder can be sent whole, but not fetched whole. Zip it there first.
