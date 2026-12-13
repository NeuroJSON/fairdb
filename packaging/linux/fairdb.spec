# Built by packaging/linux/build.sh from a tree already made (no compilation here).
%global debug_package %{nil}
# the binary is stripped by build.sh already; no other changes to the files
%global __os_install_post %{nil}
%define _build_id_links none

Name:           fairdb
Version:        %{pkg_version}
Release:        1
Summary:        A CouchDB-compatible document database storing BJData
License:        Apache-2.0
URL:            https://github.com/NeuroJSON/fairdb
Requires(pre):  shadow-utils
AutoReqProv:    yes

%description
FairDB answers CouchDB 3's HTTP API and replication protocol, stores documents as BJData,
and reads N-D arrays by region. Fauxton, CouchDB's web interface, is included.

%install
cp -a %{pkg_root}/. %{buildroot}/

%files
/usr/bin/fairdb
/usr/share/fairdb
/usr/share/doc/fairdb
/usr/lib/systemd/system/fairdb.service
%dir /etc/fairdb
%config(noreplace) /etc/fairdb/fairdb.ini

# the same scripts as the Debian package's, copied in when the package is built
%post
%(cat %{pkg_scripts}/postinst)

%preun
%(cat %{pkg_scripts}/prerm)

%postun
%(cat %{pkg_scripts}/postrm)
