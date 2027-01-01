# sourced on the box. W = per-goal scratch (override: W=/var/tmp/<run>), R = pinned Arch root
W=${W:-/var/tmp/aur-test}; R=$W/root
ALA=2026/10/25
# ns-root: single-uid user namespace, real uid -> 0 (no setuid, no sudo on the box)
asroot() { bwrap --unshare-user --uid 0 --gid 0 --bind "$R" / --proc /proc --dev /dev \
  --tmpfs /tmp --ro-bind /etc/resolv.conf /etc/resolv.conf \
  --clearenv --setenv PATH /usr/local/sbin:/usr/local/bin:/usr/bin --setenv HOME /root \
  --setenv LANG C.UTF-8 --setenv TERM dumb --chdir / -- "$@"; }
# non-root builder (uid 1000 inside the ns, real uid outside)
asuser() { bwrap --unshare-user --uid 1000 --gid 1000 --bind "$R" / --proc /proc --dev /dev \
  --tmpfs /tmp --ro-bind /etc/resolv.conf /etc/resolv.conf \
  --clearenv --setenv PATH /usr/local/bin:/usr/bin --setenv HOME /home/builder \
  --setenv USER builder --setenv LOGNAME builder --setenv LANG C.UTF-8 --setenv TERM dumb \
  ${BWRAP_EXTRA:-} --chdir /home/builder -- "$@"; }
# built package file name, from the PKGBUILD staged in $W/pkg (no hard-coded version)
pkgfile() { (. "$W/pkg/PKGBUILD"; echo "$pkgname-$pkgver-$pkgrel-x86_64.pkg.tar.zst"); }
