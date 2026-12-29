#!/bin/sh
CONF=/etc/config/qpkg.conf
QPKG_NAME="SonicUPnP"
QPKG_ROOT=$(/sbin/getcfg "$QPKG_NAME" Install_Path -f "$CONF")
PIDFILE="$QPKG_ROOT/data/sonic-upnp.pid"
LOGFILE="$QPKG_ROOT/data/sonic-upnp.log"

case "$1" in
  start)
    ENABLED=$(/sbin/getcfg "$QPKG_NAME" Enable -u -d FALSE -f "$CONF")
    if [ "$ENABLED" != "TRUE" ]; then
        echo "$QPKG_NAME is disabled."
        exit 1
    fi
    cd "$QPKG_ROOT" || exit 1
    mkdir -p "$QPKG_ROOT/data/.SonicUPnP" || exit 1

    if [ -f "$PIDFILE" ]; then
        OLD_PID=$(cat "$PIDFILE" 2>/dev/null)
        if [ -n "$OLD_PID" ] && kill -0 "$OLD_PID" 2>/dev/null; then
            echo "$QPKG_NAME is already running (PID $OLD_PID)."
            exit 0
        fi
    fi

    # Expose QNAP bundled ffmpeg if present for optional on-the-fly transcoding/ReplayGain
    PATH="$QPKG_ROOT/bin:/mnt/ext/opt/medialibrary/bin:/opt/bin:/usr/local/bin:$PATH"
    export PATH
    SONIC_UPNP_DATA_DIR="$QPKG_ROOT/data/.SonicUPnP"
    export SONIC_UPNP_DATA_DIR

    "$QPKG_ROOT/bin/sonic-upnp" --data-dir "$SONIC_UPNP_DATA_DIR" </dev/null >>"$LOGFILE" 2>&1 &
    echo $! > "$PIDFILE"
    ;;

  stop)
    if [ -f "$PIDFILE" ]; then
        PID=$(cat "$PIDFILE" 2>/dev/null)
        if [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; then
            kill -TERM "$PID" 2>/dev/null
            i=0
            while [ $i -lt 20 ] && kill -0 "$PID" 2>/dev/null; do
                sleep 0.2 2>/dev/null || sleep 1
                i=$((i + 1))
            done
            kill -0 "$PID" 2>/dev/null && kill -KILL "$PID" 2>/dev/null
        fi
        rm -f "$PIDFILE"
    else
        killall sonic-upnp 2>/dev/null || true
    fi
    ;;

  restart)
    "$0" stop
    "$0" start
    ;;

  status)
    if [ -f "$PIDFILE" ]; then
        PID=$(cat "$PIDFILE" 2>/dev/null)
        if [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; then
            echo "$QPKG_NAME is running (PID $PID)."
            exit 0
        fi
    fi
    echo "$QPKG_NAME is stopped."
    exit 3
    ;;

  *)
    echo "Usage: $0 {start|stop|restart|status}"
    exit 1
    ;;
esac

exit 0
