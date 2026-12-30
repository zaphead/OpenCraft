# Hosting a server

A server is one of your worlds, opened to others by the same app you play
with, on a Mac or on Windows. It keeps running for as long as its window is
open.

## Setting one up

1. Get the game: see the [README](../README.md#download).
2. On the title screen choose **Multiplayer**, then **Host...**, and pick a
   world or make a new one. The server's window opens.
3. On Windows, say yes if it asks whether to let OpenCraft through the
   firewall. If it never asked or you said no, press **Allow in Firewall**.
4. In your own network that's all: press **Copy** and send the invite.

For friends elsewhere:

5. Press **Find** beside Address. It asks `api.ipify.org` what your internet
   address is and puts it in the invite. If you have a name for your network,
   type that instead.
6. Tell your router to pass the port (4747 unless you change it), TCP, on to the
   computer the server is on. Routers call this port forwarding. Give that
   computer a fixed address in the router too, or it may stop working one day.
7. Copy the invite again, now that it has the new address in it.

Some internet providers share one address among many homes ("CGNAT"). Then
nobody can reach you however the router is set up; ask them for an address of
your own.

To have it always there, turn on **Start When I Log In**, and have the computer
log in by itself and not sleep. While it runs, the server keeps the computer
from sleeping on its own, but not from sleeping when a laptop is closed.

## Who may come in

Anyone needs the invite: it holds the server's key, so a wrong server can't
pose as yours. On top of that:

- **Password**: asked for once, when somebody new joins. It isn't in the
  invite, so tell them separately.
- **Ask Me First**: new people show up in the list and wait for you to press
  **Let Them In**.
- **Kick** sends somebody off, **Ban** keeps them off.

Everyone starts as a **Player**, who can't use commands. **Trusted** players
can, for building and getting about. An **Owner** can do everything you can,
including kick, ban and make others owners.

A name belongs to whoever uses it first: their game has a key that proves it's
them. If somebody gets a new computer, press **Forget** at their name and let
them in when they ask. What they had is still there. Their key is `player.key` in the
game's data folder; copying that works as well.

## Backups and updates

The world is backed up every two hours while people play, and before every
update. **Backups...** lists them, makes one now, and goes back to one. What the
world was like until then is kept beside them, in `backups/before <date>`.

Everyone on a server needs the same version of the game. With **Update When
Nobody's On**, which is on to begin with, the server gets a new version when
there is one and starts again with it. Friends are told to update when they
try to join. If the new version can't open the world, the old one comes back
with the world as it was.

## Without a window

```bash
opencraft --serve "My World" --headless
```

On a Mac that's `/Applications/OpenCraft.app/Contents/MacOS/OpenCraft`. It prints
the invite and what happens, and takes commands: `help`, `list`,
`allow <name>`, `role trusted <name>`, `stop` and so on. It says when there's an
update but doesn't install it. On Windows use the window: the app has no
terminal of its own there.

The rules are in `server/server.json` in the world's folder. Change it only while
the server is stopped.

## How it works

- `oc-server` runs the world just as when you play alone; `start_shared` adds a
  `Door` (`share.rs`), through which guests come in, and `access.rs` keeps the
  rules and the people.
- `oc-net` listens on one TCP port. Every connection is encrypted and both
  ends prove who they are (Noise IK, with X25519, ChaCha20-Poly1305 and
  BLAKE2s). Nothing is unpacked from anyone who doesn't know the server's
  public key. The password is kept as an Argon2id hash.
- Then come versions, name and password, and after that the same messages as
  within one app. Terrain is paced (`Flow`) to what a connection takes, so
  that moving and building stay quick, and how much anyone may send is limited.
- The server's own key is `server/key` in the world. Whoever has it can pose as
  your server; backups don't include it.
