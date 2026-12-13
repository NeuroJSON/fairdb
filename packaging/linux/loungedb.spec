# Built by packaging/linux/build.sh from a tree already made (no compilation here).
%global debug_package %{nil}
# the binary is stripped by build.sh already; no other changes to the files
%global __os_install_post %{nil}
%define _build_id_links none

Name:           loungedb
Version:        %{pkg_version}
Release:        1
Summary:        A CouchDB-compatible document database storing BJData
License:        Apache-2.0
URL:            https://github.com/fangq/loungedb
Requires(pre):  shadow-utils
AutoReqProv:    yes

%description
LoungeDB answers CouchDB 3's HTTP API and replication protocol, stores documents as BJData,
and reads N-D arrays by region. Fauxton, CouchDB's web interface, is included.

%install
cp -a %{pkg_root}/. %{buildroot}/

%files
/usr/bin/loungedb
/usr/share/loungedb
/usr/share/doc/loungedb
/usr/lib/systemd/system/loungedb.service
%dir /etc/loungedb
%config(noreplace) /etc/loungedb/loungedb.ini

# the same scripts as the Debian package's, copied in when the package is built
%post
%(cat %{pkg_scripts}/postinst)

%preun
%(cat %{pkg_scripts}/prerm)

%postun
%(cat %{pkg_scripts}/postrm)
