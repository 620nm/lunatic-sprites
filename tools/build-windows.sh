#!/bin/sh
# Cross-build the Windows .exe from Linux with zig as the mingw-w64 linker.
# Output: target/x86_64-pc-windows-gnu/release/lunatic-sprites.exe
set -eu
here=$(cd "$(dirname "$0")" && pwd)
shims=$(mktemp -d -p "${XDG_CACHE_HOME:-$HOME/.cache}" lunatic-shims.XXXXXX)
trap 'rm -rf "$shims"' EXIT
printf '#!/bin/sh\nexec zig dlltool "$@"\n' > "$shims/x86_64-w64-mingw32-dlltool"
chmod +x "$shims/x86_64-w64-mingw32-dlltool"
PATH="$shims:$PATH" CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$here/zig-win-cc" \
  cargo build --release --target x86_64-pc-windows-gnu "$@"
