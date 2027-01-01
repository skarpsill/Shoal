# asio-sys 0.4 adds host, host/pc and common. Recent Steinberg headers also
# include host/pc/asiolist.h relative to the SDK root. Supply it to both tools.
$root = (Resolve-Path -LiteralPath $env:CPAL_ASIO_DIR).Path.Replace('\', '/')
if (!(Test-Path -LiteralPath "$root/host/pc/asiolist.h")) {
    throw 'CPAL_ASIO_DIR must contain host/pc/asiolist.h'
}
$env:CC_SHELL_ESCAPED_FLAGS = "1"
$env:CXXFLAGS = "$env:CXXFLAGS /I`"$root`"".Trim()
$env:BINDGEN_EXTRA_CLANG_ARGS = "$env:BINDGEN_EXTRA_CLANG_ARGS -I`"$root`"".Trim()
