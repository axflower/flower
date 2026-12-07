CARGO ?= cargo
CARGO_TARGET_DIR ?= target
PREFIX ?= /usr
DESTDIR ?=
export CARGO_TARGET_DIR PREFIX DESTDIR

.PHONY: ibus install-ibus uninstall-ibus test-ibus

ibus:
	$(CARGO) build --locked --release --features linux-ibus --bin flower-ibus

# Build as an ordinary user first. Installation itself never invokes Cargo.
install-ibus:
	@case "$$PREFIX" in /*) ;; *) echo "PREFIX must be an absolute path" >&2; exit 1;; esac; \
	case "$$PREFIX" in *[!a-zA-Z0-9_./-]*) echo "PREFIX contains unsupported characters" >&2; exit 1;; esac
	install -Dm755 "$$CARGO_TARGET_DIR/release/flower-ibus" \
		"$$DESTDIR$$PREFIX/libexec/flower-ibus"
	@set -e; \
	directory="$$DESTDIR$$PREFIX/share/ibus/component"; \
	install -d "$$directory"; \
	tmp=$$(mktemp "$$directory/.flower.XXXXXX"); \
	trap 'rm -f -- "$$tmp"' EXIT; \
	sed "s|@PREFIX@|$$PREFIX|g" linux/flower.xml.in > "$$tmp"; \
	chmod 644 "$$tmp"; \
	mv -fT -- "$$tmp" "$$directory/flower.xml"

uninstall-ibus:
	@case "$$PREFIX" in /*) ;; *) echo "PREFIX must be an absolute path" >&2; exit 1;; esac
	rm -f -- "$$DESTDIR$$PREFIX/libexec/flower-ibus" \
		"$$DESTDIR$$PREFIX/share/ibus/component/flower.xml"

test-ibus: ibus
	sh scripts/test-ibus.sh "$(MAKE)"
