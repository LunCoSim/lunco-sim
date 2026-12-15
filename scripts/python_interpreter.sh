#!/usr/bin/env bash
# Shared Python interpreter resolution for repository test scripts.
# `LUNCOSIM_PYTHON` names the interpreter explicitly. Otherwise Windows POSIX
# shells (Git Bash, MSYS2, Cygwin) use the `py` launcher that the python.org
# installer provides, because `python3` there is usually the Microsoft Store
# alias; every other platform uses `python3`.

resolve_python() {
    local python
    if [[ -n "${LUNCOSIM_PYTHON:-}" ]]; then
        python="$LUNCOSIM_PYTHON"
    else
        case "$(uname -s)" in
            MINGW*|MSYS*|CYGWIN*) python="py" ;;
            *) python="python3" ;;
        esac
    fi
    if ! "$python" -c 'import sys; raise SystemExit(sys.version_info[0] != 3)' >/dev/null 2>&1; then
        echo "Python 3 is not runnable as '$python'; set LUNCOSIM_PYTHON to the interpreter" >&2
        return 2
    fi
    printf '%s\n' "$python"
}
