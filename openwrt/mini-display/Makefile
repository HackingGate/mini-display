# The package for OpenWrt. It builds the sources around it; ../build.sh runs it in
# the SDK.
include $(TOPDIR)/rules.mk

SOURCES:=$(CURDIR)/../..

# What Cargo.toml says of the program.
fact=$(shell sed -n 's/^$(1) = "\(.*\)"/\1/p' $(SOURCES)/Cargo.toml)
HOMEPAGE:=$(call fact,repository)

PKG_NAME:=mini-display
PKG_VERSION:=$(call fact,version)
PKG_RELEASE:=1

PKG_MAINTAINER:=$(shell sed -n 's/^Maintainer: //p' $(SOURCES)/debian/control)
PKG_LICENSE:=$(call fact,license)
PKG_LICENSE_FILES:=LICENSE

PKG_BUILD_DEPENDS:=rust/host
PKG_BUILD_PARALLEL:=1

include $(INCLUDE_DIR)/package.mk
include $(TOPDIR)/feeds/packages/lang/rust/rust-package.mk

# Where the program looks for its defaults.
CARGO_PKG_VARS+=MD_DATADIR=/usr/share/mini-display

define Package/mini-display
  SECTION:=utils
  CATEGORY:=Utilities
  TITLE:=Status display for small screens
  URL:=$(HOMEPAGE)
  DEPENDS:=$(RUST_ARCH_DEPENDS)
endef

define Package/mini-display/description
  Shows network throughput, addresses, battery and system state on a
  small screen. Pages are described in a text file and adapt to the size of the
  panel. Panels on SPI also need kmod-spi-dev, others their kernel driver.
endef

define Package/mini-display/conffiles
/etc/mini-display/config.ini
endef

define Build/Prepare
	mkdir -p $(PKG_BUILD_DIR)
	$(CP) $(addprefix $(SOURCES)/,Cargo.toml Cargo.lock LICENSE src data etc) $(PKG_BUILD_DIR)/
endef

define Package/mini-display/install
	$(INSTALL_DIR) $(1)/usr/sbin $(1)/etc/init.d $(1)/etc/mini-display/conf.d $(1)/lib/upgrade/keep.d
	$(INSTALL_BIN) $(PKG_INSTALL_DIR)/bin/mini-display $(1)/usr/sbin/
	$(INSTALL_BIN) ./files/mini-display.init $(1)/etc/init.d/mini-display
	$(INSTALL_DATA) ./files/mini-display.keep $(1)/lib/upgrade/keep.d/mini-display
	$(INSTALL_DATA) $(PKG_BUILD_DIR)/etc/config.ini $(1)/etc/mini-display/
	$(SED) 's|sudo ||; s|systemctl reload mini-display|/etc/init.d/mini-display reload|' \
		-e 's|/usr/share/doc/mini-display/|$(HOMEPAGE)/tree/main/docs/|' \
		$(1)/etc/mini-display/config.ini
	$(INSTALL_DIR) $(1)/usr/share/mini-display
	$(CP) $(PKG_BUILD_DIR)/data/* $(1)/usr/share/mini-display/
endef

$(eval $(call BuildPackage,mini-display))
