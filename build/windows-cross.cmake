# CMake toolchain for cross-compiling from Linux. Clang 14 (Ubuntu 22.04) cannot compile Opus's
# optional SSE4.1/AVX2 code in MSVC mode, so the portable code is used. Native Windows builds do not need this file.
include("$ENV{XWIN_CMAKE_TOOLCHAIN}")
set(OPUS_DISABLE_INTRINSICS ON CACHE BOOL "" FORCE)
