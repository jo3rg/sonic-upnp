#!/bin/sh
# Sonic UPnP QNAP QPKG Installer (QTS 4.x / 5.x / QuTS hero compatible)
set -e

. ./qpkg.cfg

CONF="/etc/config/qpkg.conf"
SYS_INIT_DIR="/etc/init.d"
SYS_STARTUP_DIR="/etc/rcS.d"
SYS_SHUTDOWN_DIR="/etc/rcK.d"
SYS_RSS_IMG_DIR="/home/httpd/RSS/images"

log_info() {
    echo "[Sonic UPnP] $1"
    if [ -x /sbin/log_tool ]; then
        /sbin/log_tool -t0 -uSystem -p127.0.0.1 -mlocalhost -a "[App Center] $1" 2>/dev/null || true
    fi
}

find_qpkg_base() {
    if [ -n "$QINSTALL_PATH" ] && [ -d "$QINSTALL_PATH" ]; then
        QPKG_INSTALL_PATH="$QINSTALL_PATH"
        return 0
    fi
    PUBLIC_PATH=$(/sbin/getcfg Public path -f /etc/config/smb.conf 2>/dev/null || true)
    if [ -n "$PUBLIC_PATH" ] && [ -d "$PUBLIC_PATH" ]; then
        P1=$(echo "$PUBLIC_PATH" | cut -d "/" -f 2)
        P2=$(echo "$PUBLIC_PATH" | cut -d "/" -f 3)
        if [ -d "/${P1}/${P2}" ]; then
            QPKG_INSTALL_PATH="/${P1}/${P2}/.qpkg"
            return 0
        fi
    fi
    for d in /share/CACHEDEV1_DATA /share/MD0_DATA /share/HDA_DATA /share/ZFS530_DATA; do
        if [ -d "$d/.qpkg" ]; then
            QPKG_INSTALL_PATH="$d/.qpkg"
            return 0
        fi
    done
    echo "Could not locate QNAP .qpkg installation volume."
    exit 1
}

find_qpkg_base
QPKG_DIR="${QPKG_INSTALL_PATH}/${QPKG_NAME}"

# Stop previous version if upgrading
if [ -x "${QPKG_DIR}/${QPKG_SERVICE_PROGRAM}" ]; then
    log_info "Stopping existing ${QPKG_NAME} before upgrade..."
    "${QPKG_DIR}/${QPKG_SERVICE_PROGRAM}" stop || true
fi

mkdir -p "${QPKG_DIR}"

# Extract payload while preserving existing user data directory
tar -xzf ./data.tar.gz -C "${QPKG_DIR}"
chmod 755 "${QPKG_DIR}/${QPKG_SERVICE_PROGRAM}" "${QPKG_DIR}/bin/sonic-upnp"

# Install QTS App Center icons
if [ -d "${SYS_RSS_IMG_DIR}" ]; then
    [ -f "${QPKG_DIR}/.qpkg_icon.gif" ] && cp -f "${QPKG_DIR}/.qpkg_icon.gif" "${SYS_RSS_IMG_DIR}/${QPKG_NAME}.gif"
    [ -f "${QPKG_DIR}/.qpkg_icon_80.gif" ] && cp -f "${QPKG_DIR}/.qpkg_icon_80.gif" "${SYS_RSS_IMG_DIR}/${QPKG_NAME}_80.gif"
    [ -f "${QPKG_DIR}/.qpkg_icon_gray.gif" ] && cp -f "${QPKG_DIR}/.qpkg_icon_gray.gif" "${SYS_RSS_IMG_DIR}/${QPKG_NAME}_gray.gif"
fi

# Register init script and runlevel symlinks
ln -sf "${QPKG_DIR}/${QPKG_SERVICE_PROGRAM}" "${SYS_INIT_DIR}/${QPKG_SERVICE_PROGRAM}"
ln -sf "${SYS_INIT_DIR}/${QPKG_SERVICE_PROGRAM}" "${SYS_STARTUP_DIR}/QS${QPKG_RC_NUM}${QPKG_NAME}"
ln -sf "${SYS_INIT_DIR}/${QPKG_SERVICE_PROGRAM}" "${SYS_SHUTDOWN_DIR}/QK${QPKG_RC_NUM}${QPKG_NAME}"

# Create clean uninstaller used by QTS App Center
cat > "${QPKG_DIR}/.uninstall.sh" <<EOF
#!/bin/sh
"${QPKG_DIR}/${QPKG_SERVICE_PROGRAM}" stop 2>/dev/null || true
rm -f "${SYS_INIT_DIR}/${QPKG_SERVICE_PROGRAM}"
rm -f "${SYS_STARTUP_DIR}/QS${QPKG_RC_NUM}${QPKG_NAME}"
rm -f "${SYS_SHUTDOWN_DIR}/QK${QPKG_RC_NUM}${QPKG_NAME}"
rm -f "${SYS_RSS_IMG_DIR}/${QPKG_NAME}.gif" "${SYS_RSS_IMG_DIR}/${QPKG_NAME}_80.gif" "${SYS_RSS_IMG_DIR}/${QPKG_NAME}_gray.gif"
EOF
chmod 755 "${QPKG_DIR}/.uninstall.sh"

# Register package in /etc/config/qpkg.conf
NOW_DATE=$(date +%Y-%m-%d)
/sbin/setcfg "${QPKG_NAME}" Name "${QPKG_NAME}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Display_Name "${QPKG_DISPLAY_NAME}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Version "${QPKG_VER}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Author "${QPKG_AUTHOR}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" QPKG_File "${QPKG_NAME}.qpkg" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Date "${NOW_DATE}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Shell "${QPKG_DIR}/${QPKG_SERVICE_PROGRAM}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Install_Path "${QPKG_DIR}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" WebUI "${QPKG_WEBUI}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Web_Port "${QPKG_WEB_PORT}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Service_Port "${QPKG_SERVICE_PORT}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" RC_Number "${QPKG_RC_NUM}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Desktop "${QPKG_DESKTOP_APP}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Win_Width "${QPKG_DESKTOP_APP_WIN_WIDTH}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Win_Height "${QPKG_DESKTOP_APP_WIN_HEIGHT}" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Enable "TRUE" -f "${CONF}"
/sbin/setcfg "${QPKG_NAME}" Status "complete" -f "${CONF}"

log_info "Installed ${QPKG_DISPLAY_NAME} ${QPKG_VER} to ${QPKG_DIR}. Starting service..."
"${QPKG_DIR}/${QPKG_SERVICE_PROGRAM}" start || true
exit 0
