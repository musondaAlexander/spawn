# Connect a computer

## With the Spawn client

1. **They install the client.** The person you are helping downloads *Spawn Client* from [the website](https://musondaalexander.github.io/spawn/#client), opens it, and chooses *Set up*, then *Yes*. If Windows does not recognise the app, they choose *More info*, then *Run anyway*. On Linux they run it with `sudo`, then `sudo spawn-agent accept`, and leave that open.
2. **They read you the code,** nine digits such as `813 542 116`. You type it in on the Computers page.
3. **They accept.** Their Spawn window shows your name, your computer and a number that your screen shows too. Accepting needs an administrator of that computer.

The computer is then on your list, under its own name. To see a name you know instead, such as *Grace's laptop*, open its page and choose *Give it a name you know*. Nothing changes on the computer itself. Next time you need not ask. The person sees in their window who has access and can end it at any time.

## With your own setup file

For computers that are yours to manage, make a setup file. A computer set up with it belongs to your controller, so nobody there has to accept.

1. **Get the setup file.** In the dashboard, choose *Add a computer* and download the file for Windows or Linux. The files that setup left on your Desktop work too. One file works for 30 days, on up to 100 computers.
2. **Run it on the computer.** On Windows, open it, choose *Set up*, then *Yes*. On Linux:

   ```sh
   chmod +x spawn-node-setup-linux-x86_64
   sudo ./spawn-node-setup-linux-x86_64
   ```

3. **Ask for the code.** Spawn shows them nine digits, such as `813 542 116`. They can see it again from *Spawn* in the Start menu, or with `spawn-agent code` on Linux.
4. **Type it in on the Computers page.** Check that the computer it finds is theirs, give it a name, and choose *Connect this computer*. It comes online within seconds.

The computer's page shows how it is doing, runs commands on it and keeps their output. *Remove this computer* cuts it off at once and for good. To add it again, its user installs from a new setup file.

## What the code can and cannot do

The code is not a password. It tells you which computer is theirs, and on its own it gives no access.

Your own setup file does carry a key: anyone who has it can *ask* to join your control machine. Nothing joins until you connect it.

## A computer someone else set up

If a computer already has Spawn from another control machine, type its code all the same. Spawn finds it over the internet and asks the person there. Their Spawn window shows your name, your computer and a number that your screen shows too. Once they choose *Accept*, the computer is on your list, and next time you need not ask.

Accepting needs an administrator of that computer. On Linux, they run `sudo spawn-agent accept`.

The person sees in their window who has access and can end it at any time. *Get a new code* ends everyone's access.

## End access on Linux

There is no Spawn window on Linux. Use a terminal there:

```sh
sudo spawn-agent end-access
```

Everyone loses access at once, and the commands they are running stop. It lists who they were. To end the access of only one, add their number: `sudo spawn-agent end-access 204 118 733`. It is the number you saw when you accepted them. With a wrong number nothing changes, and it shows who has access.

They have to ask again to get back in, or run their setup file there again. What they already changed or installed stays. This needs Spawn 0.6.2 or newer on that computer: `sudo spawn-agent update` installs it.

## Many computers and several helpers

Let them all join [a server](server.md).

## From a terminal

```powershell
spawn node pending
spawn node approve n_1a2b3c4d --name "FRONT DESK LAPTOP" --device-type laptop --purpose support --reason "new laptop"
spawn node deny n_5e6f7a8b --reason "not ours"
```

Here you compare fingerprints instead of the code: the one that `spawn node pending` shows must match the one on the computer.
