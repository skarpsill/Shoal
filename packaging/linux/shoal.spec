Name: shoal
Version: %{shoal_version}
Release: 1%{?dist}
Summary: Hi-fi player for local music collections
License: MIT
URL: https://github.com/skarpsill/Shoal
Source0: payload.tar.gz
AutoReqProv: yes
Requires: libX11.so.6()(64bit)
Requires: libxkbcommon.so.0()(64bit)
Requires: libwayland-client.so.0()(64bit)
Requires: libGL.so.1()(64bit)
Requires: libEGL.so.1()(64bit)
%global debug_package %{nil}

%description
Play and organize local music with a graphic and parametric equalizer.

%install
mkdir -p %{buildroot}
tar -xzf %{SOURCE0} -C %{buildroot}

%files
%{_bindir}/shoal
%{_datadir}/applications/app.shoal.Shoal.desktop
%{_datadir}/metainfo/app.shoal.Shoal.metainfo.xml
%{_datadir}/icons/hicolor/*/apps/app.shoal.Shoal.*
%license %{_datadir}/licenses/shoal
