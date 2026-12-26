#!/bin/sh
# For the unprivileged, disposable test pod only. All paths are on emptyDir.
set -eu
cd /work
mkdir -p apt/lists/partial apt/archives/partial
echo 'deb https://deb.debian.org/debian bookworm main' > apt/sources.list
apt() {
  apt-get -o Dir::Etc::sourceparts=- -o Dir::Etc::sourcelist=/work/apt/sources.list \
    -o Dir::State::Lists=/work/apt/lists -o Dir::Cache=/work/apt \
    -o Dir::Log=/work/apt -o Dir::State::extended_states=/work/apt/state \
    -o Acquire::Languages=none "$@"
}
apt update
apt -s --no-install-recommends install intel-opencl-icd ocl-icd-libopencl1 clinfo libgomp1 > apt/plan
(cd apt/archives && apt download $(awk '/^Inst / {print $2}' /work/apt/plan))
for f in apt/archives/*.deb; do dpkg-deb -x "$f" rootfs; done
cd rootfs
ln -sf libOpenCL.so.1 usr/lib/x86_64-linux-gnu/libOpenCL.so
sed -i "s|^/usr/|/work/rootfs/usr/|" etc/OpenCL/vendors/*.icd
cat etc/OpenCL/vendors/*.icd
usr/bin/clinfo -l
