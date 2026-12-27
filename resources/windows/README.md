# What Windows reads in `machopo.exe`

`machopo.manifest` is the executable's [application manifest](https://learn.microsoft.com/en-us/windows/win32/sbscs/application-manifests), put inside it with the icon by `crates/shell/build.rs`.

- [`consoleAllocationPolicy`](https://learn.microsoft.com/en-us/windows/console/console-allocation-policy) `detached`: opened from Explorer, machopo has no console window. Started in a terminal, it has the terminal's console and prints there as any other program, and the shell waits for it. Windows before 11 24H2 doesn't know the setting and opens a console window.
