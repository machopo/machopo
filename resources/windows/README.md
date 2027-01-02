# What Windows has of machopo

## `machopo.manifest`

It is the executable's [application manifest](https://learn.microsoft.com/en-us/windows/win32/sbscs/application-manifests), put inside it with the icon by `crates/shell/build.rs`.

- [`consoleAllocationPolicy`](https://learn.microsoft.com/en-us/windows/console/console-allocation-policy) `detached`: opened from Explorer, machopo has no console window. Started in a terminal, it has the terminal's console and prints there as any other program, and the shell waits for it. Windows before 11 24H2 doesn't know the setting and opens a console window.

## `installer.iss`

What `scripts/dist.py installer` has [Inno Setup](https://jrsoftware.org/isinfo.php) make the installer of: where machopo is put, what is in the Start menu, what is said in each language, and what is done while it is open.

- **The folder, the `AppId` and the name** are how an installer finds the one before it. They stay as they are: with another, people have two machopos, and the old one is never updated.
- **A file that machopo no longer comes with** has to be named in `[InstallDelete]`, or it stays where the one before is replaced. All of `licenses/` is removed each time already. The trial of an installer doesn't see this: it installs the same one twice.
- **A new Inno Setup**: change `INNO_SETUP` and `INNO_SETUP_SHA256` in `scripts/dist.py` (the hash is the one GitHub says of the release's file), make an installer, and try it with `dist.py smoke`. Look at its windows in each language too: the words that aren't ours are Inno Setup's.
- **Another language of machopo's** is a line in `[Languages]` and one each of ours in `[Messages]` and `[CustomMessages]`.
