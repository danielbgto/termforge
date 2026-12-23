# Local binary packaging. build-rpm.sh stages only the tested release payload.
%global debug_package %{nil}
Name:           termforge
Version:        %{tf_version}
Release:        1%{?dist}
ExclusiveArch:  x86_64
Summary:        GTK4 connection manager for SSH, SFTP and remote desktops
License:        GPL-3.0-only
URL:            https://github.com/danielbgto/termforge
Source0:        %{name}-%{version}.tar.gz

Requires:       openssh-clients
Requires:       fuse-sshfs
Requires:       fuse3
Requires:       python3
Requires:       python3-pyyaml
Requires:       libsecret
Requires:       webkitgtk6.0
Requires:       polkit
Requires:       ksshaskpass
Recommends:     freerdp
Recommends:     virt-viewer
Suggests:       dolphin, kio-extras

%description
TermForge provides tabbed VTE terminals, SSH jump hosts, a graphical SFTP
browser, Linux monitoring and FreeRDP integration.

%prep
%setup -q

%install
mkdir -p "%{buildroot}"
cp -a usr "%{buildroot}/"

%check
test -x "%{buildroot}%{_bindir}/termforge"
desktop-file-validate "%{buildroot}%{_datadir}/applications/io.github.danielbgto.TermForge.desktop"

%files
%license %{_datadir}/licenses/%{name}/LICENSE
%{_datadir}/polkit-1/actions/io.github.danielbgto.termforge.policy
%{_bindir}/termforge
%{_datadir}/applications/io.github.danielbgto.TermForge.desktop
%{_datadir}/icons/hicolor/*/apps/io.github.danielbgto.TermForge.png
%{_datadir}/icons/hicolor/scalable/apps/io.github.danielbgto.TermForge.svg
%{_docdir}/%{name}
