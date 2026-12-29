#!/bin/bash
# item 6b: launch the installed binary read-only from the clean root on a boxd display lease
# (run via the display lease "launch" op, which sets DISPLAY/XAUTHORITY; webkit sandbox off: nested userns)
bwrap --unshare-user --uid 1000 --gid 1000 --ro-bind "${W:-/var/tmp/aur-test}/root" / --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run --tmpfs /home/builder --bind /tmp/.X11-unix /tmp/.X11-unix --ro-bind "$XAUTHORITY" /tmp/.Xauthority --clearenv --setenv PATH /usr/bin --setenv HOME /home/builder --setenv XDG_RUNTIME_DIR /run --setenv DISPLAY "$DISPLAY" --setenv XAUTHORITY /tmp/.Xauthority --setenv LANG C.UTF-8 --setenv WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS 1 --setenv WEBKIT_DISABLE_DMABUF_RENDERER 1 -- /usr/bin/opensidian
