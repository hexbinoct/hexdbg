#!/bin/sh
# A stand-in for ssh in the pipeTransport test: the first argument is the "host", the rest are
# joined into one command string and run by a shell, which is what ssh does on the far side --
# so an unquoted path with a space in it breaks here exactly as it would there. Each call is
# logged to $HEXDBG_PIPE_LOG.
host="$1"; shift
echo "host=$host cmd=$*" >> "${HEXDBG_PIPE_LOG:-/dev/null}"
exec sh -c "$*"
