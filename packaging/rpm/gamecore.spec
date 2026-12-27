# Fedora, Nobara; on Bazzite the built packages are layered with rpm-ostree
# (see packaging/README.md).
#
# Built with Fedora's cargo macros and vendored crates, as the Rust packaging guidelines
# describe for projects whose dependencies are not packaged ("Using vendor tarballs"):
# Source1 is made with
#   cargo vendor --locked --versioned-dirs --sync ui/Cargo.toml vendor
#   tar -cJf gamecore-0.3.0-vendor.tar.xz vendor
# so the build needs no network (mock, COPR). packaging/ci/build-rpm.sh does both steps.

%bcond check 1

# The upstream version; a pre-release such as 0.1.0-beta.3 is 0.1.0~beta.3 here, as the tilde
# makes it sort before 0.1.0
%global upstream_version 0.3.0

Name:           gamecore
Version:        0.3.0
Release:        1%{?dist}
Summary:        Per-game system tuning for Linux

# GameCore itself is MIT. LICENSE.dependencies (made by %%cargo_license during the build) lists
# the licences of the crates linked into each program, THIRD-PARTY-LICENSES has their texts;
# this tag is their sum, as %%cargo_license_summary prints it, for both packages.
# CC-BY-SA-4.0: pictures of the documentation (docs/images/README.md).
License:        MIT AND (Apache-2.0 OR MIT) AND (Unlicense OR MIT) AND CC-BY-SA-4.0
URL:            https://dmopp.github.io/gamecore/
Source0:        https://github.com/dMopp/gamecore/archive/v%{upstream_version}/gamecore-%{upstream_version}.tar.gz
Source1:        gamecore-%{upstream_version}-vendor.tar.xz

BuildRequires:  cargo-rpm-macros >= 25
# gtk4-rs 0.11 needs Rust 1.92
BuildRequires:  rust >= 1.92
BuildRequires:  make
BuildRequires:  pkgconfig(gtk4) >= 4.12
BuildRequires:  pkgconfig(libadwaita-1) >= 1.5
BuildRequires:  systemd-rpm-macros
BuildRequires:  desktop-file-utils
BuildRequires:  appstream

# busctl (power profile) and systemd-run (start/stop commands) are part of systemd. The
# program looks for them when it needs them and reports a missing one.
Requires:       systemd
%{?systemd_requires}
# Either power-profiles-daemon or tuned-ppd; without one GameCore falls back to the CPU
# governor for the power profile
Recommends:     ppd-service

%description
GameCore is a small system service that recognises running games (everything
Steam starts, and what the configuration names or matches) and tunes the
system for as long as they run: the AMD X3D cache or frequency mode, the
kernel's split-lock mitigation, the power profile, a sched_ext scheduler
through scx_loader, the CPU and I/O priority of the game and the CPU weight
of its systemd unit, pinning it to cores, any sysfs file or sysctl, pausing
systemd units, keeping the screen from blanking, and start and stop commands
run as the playing user. Everything is put back when the last game ends.

It also checks the system for common problems (gamecore advice) and measures
a setting against the frame times MangoHud logs (gamecore measure).

This package holds the daemon and the command line program.


%package        ui
Summary:        Window for GameCore: what the daemon does, and its profiles
Requires:       %{name}%{?_isa} = %{version}-%{release}
Requires:       hicolor-icon-theme

%description    ui
A GTK4/libadwaita window for the GameCore daemon: its status, the profile of
each running game and why it applies, an editor for profiles including regex
profiles with a live preview of the processes they match, what the hardware
offers, the optimisation advice, and a Benchmark page that sets up MangoHud and
runs A/B measurements.


%prep
%autosetup -n gamecore-%{upstream_version} -a1
%cargo_prep -v vendor


%build
# Two cargo projects, each with its own lock file; the configuration %%cargo_prep wrote at the
# top applies to ui/ as well
%cargo_build
%{cargo_license_summary}
%{cargo_license} > LICENSE.dependencies
%cargo_vendor_manifest
sh packaging/third-party-licenses.sh Cargo.toml vendor > THIRD-PARTY-LICENSES
pushd ui
%cargo_build
%{cargo_license_summary}
%{cargo_license} > LICENSE.dependencies
%cargo_vendor_manifest
sh ../packaging/third-party-licenses.sh Cargo.toml ../vendor > THIRD-PARTY-LICENSES
popd


%install
make -f packaging/Makefile install-daemon install-ui install-doc \
    DESTDIR=%{buildroot} BINDIR=%{_bindir} DATADIR=%{_datadir} DOCDIR=%{_pkgdocdir} \
    SYSCONFDIR=%{_sysconfdir} UNITDIR=%{_unitdir} \
    TARGET=target/rpm UI_TARGET=ui/target/rpm
# /var/lib/gamecore belongs to the service (StateDirectory=); owned here so that removing
# the package removes it once it is empty
install -d %{buildroot}%{_sharedstatedir}/gamecore


%check
desktop-file-validate %{buildroot}%{_datadir}/applications/io.github.dmopp.GameCore.desktop
appstreamcli validate --no-net %{buildroot}%{_metainfodir}/io.github.dmopp.GameCore.metainfo.xml
# the configuration the package installs must be one the program accepts
target/rpm/gamecore check --no-hardware %{buildroot}%{_sysconfdir}/gamecore/config.toml
%if %{with check}
%cargo_test
pushd ui
%cargo_test
popd
%endif


%post
%systemd_post gamecore.service

%preun
%systemd_preun gamecore.service

%postun
%systemd_postun_with_restart gamecore.service


%files
%license LICENSE THIRD-PARTY-LICENSES LICENSE.dependencies cargo-vendor.txt
# the documentation as in the source tree (packaging/Makefile, install-doc)
%{_pkgdocdir}
%{_bindir}/gamecore
%{_unitdir}/gamecore.service
%dir %{_sysconfdir}/gamecore
%config(noreplace) %{_sysconfdir}/gamecore/config.toml
%ghost %dir %{_sharedstatedir}/gamecore

%files ui
%license LICENSE ui/THIRD-PARTY-LICENSES ui/LICENSE.dependencies ui/cargo-vendor.txt
%{_bindir}/gamecore-ui
%{_datadir}/applications/io.github.dmopp.GameCore.desktop
%{_metainfodir}/io.github.dmopp.GameCore.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/io.github.dmopp.GameCore.svg
%{_datadir}/icons/hicolor/symbolic/apps/io.github.dmopp.GameCore-symbolic.svg


%changelog
* Sun Dec 27 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.3.0-1
- A new look for the window, with the load of every CPU
- The window takes much less memory and asks the daemon less often

* Fri Dec 25 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.2.4-1
- Settings and paused units always go back after a game
- Unsaved changes in the profile editor are kept

* Tue Dec 15 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.2.3-1
- The project website as homepage

* Tue Dec 08 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.2.2-1
- AppStream file, one short description everywhere

* Thu Dec 03 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.2.1-1
- Four more tips in gamecore advice

* Wed Dec 02 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.2.0-1
- Games noticed ending at once, detected games ignored, a calmer window

* Wed Dec 02 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.1.0-1
- First stable release

* Tue Dec 01 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.1.0~beta.3-1
- Fix: calls that wake scx_loader or power-profiles-daemon get a second try

* Mon Nov 30 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.1.0~beta.2-1
- Second beta: A/B measurement and the Benchmark page, Steam apps that are no games

* Mon Nov 30 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.1.0~beta.1-1
- First beta: priorities and core pinning, a quieter background, battery

* Mon Nov 30 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.1.0~alpha.2-1
- Second pre-release: free settings, sched_ext through scx_loader, optimisation advice

* Sun Nov 29 2026 Daniel Quolke <5166587+dMopp@users.noreply.github.com> - 0.1.0~alpha.1-1
- First public pre-release
