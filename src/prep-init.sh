#!/bin/sh
/bin/busybox mount -t proc proc /proc
/bin/busybox mount -t sysfs sysfs /sys 2>/dev/null
# Optional one-shot mode (zero-sail `format-data-disk` flow): if the kernel
# cmdline contains zero-sail-format-data, make /dev/sda1 an ext4 filesystem
# and power off. Phase 1 (no partition yet): insmod sd_mod, hand-write a
# single-partition MBR (BusyBox fdisk would be interactive), try a partition
# reread, else reboot so the kernel registers the partition at boot.
# Phase 2 (/dev/sda1 present): format with real e2fsprogs mke2fs (BusyBox
# mke2fs is ext2-only fallback). NEVER runs for boot-linux (no cmdline token).
if /bin/busybox grep -q zero-sail-format-data /proc/cmdline; then
	echo "ZERO-SAIL-FORMAT-DATA-BEGIN"
	do_format() {
		ok=0
		if [ -x /sbin/mke2fs ]; then
			/sbin/mke2fs -t ext4 -F /dev/sda1 && ok=1
		fi
		if [ $ok -eq 0 ]; then
			/bin/busybox mke2fs /dev/sda1 && ok=1
		fi
		if [ $ok -eq 1 ]; then
			/bin/busybox sync
			echo "ZERO-SAIL-DATA-FORMATTED"
		else
			echo "ZERO-SAIL-DATA-FORMAT-FAILED"
		fi
	}
	/bin/busybox mount -t devtmpfs devtmpfs /dev
	/bin/busybox insmod /sd_mod.ko
	i=0
	while [ ! -b /dev/sda -a $i -lt 30 ]; do /bin/busybox sleep 1; i=$((i + 1)); done
	i=0
	while [ ! -b /dev/sda1 -a $i -lt 5 ]; do /bin/busybox sleep 1; i=$((i + 1)); done
	if [ -b /dev/sda1 ]; then
		do_format
	else
		n=$(cat /sys/block/sda/size 2>/dev/null)
		p=$((n - 2048))
		echo "disk sectors=$n partition sectors=$p"
		/bin/busybox dd if=/dev/zero of=/dev/sda bs=512 count=1
		/bin/busybox printf '\000\000\002\000\203\376\377\377\000\010\000\000' | /bin/busybox dd of=/dev/sda bs=1 seek=446 conv=notrunc
		i=0
		while [ $i -lt 4 ]; do
			b=$(/bin/busybox printf '\\%03o' $(((p >> (i * 8)) & 255)))
			/bin/busybox printf "$b" | /bin/busybox dd of=/dev/sda bs=1 seek=$((458 + i)) conv=notrunc
			i=$((i + 1))
		done
		/bin/busybox printf '\125\252' | /bin/busybox dd of=/dev/sda bs=1 seek=510 conv=notrunc
		/bin/busybox sync
		echo READBACK-ENTRY; /bin/busybox dd if=/dev/sda bs=1 skip=446 count=66 | /bin/busybox od -An -tx1; echo READBACK-SIG; /bin/busybox dd if=/dev/sda bs=1 skip=510 count=2 | /bin/busybox od -An -tx1
		echo "MBR written; trying partition reread"
		/bin/busybox blockdev --rereadpt /dev/sda
		/bin/busybox sleep 1
		if [ -b /dev/sda1 ]; then
			do_format
		else
			echo "ZERO-SAIL-MBR-WRITTEN"
			/bin/busybox sync
		fi
	fi
	/bin/busybox poweroff -f
	/bin/busybox sleep 5
	/bin/busybox poweroff -f
	while true; do /bin/busybox sleep 60; done
fi
echo "ZERO-SAIL-GUEST-MARKER-BEGIN"
/bin/busybox uname -a
echo "ZERO-SAIL-GUEST-MARKER-OK"
/bin/busybox sync
/bin/busybox poweroff -f
echo "ZERO-SAIL-POWEROFF-FAILED retrying"
/bin/busybox sleep 5
/bin/busybox poweroff -f
while true; do /bin/busybox sleep 60; done
