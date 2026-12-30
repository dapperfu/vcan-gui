# Purpose: Collect every release program in build/.
# Rationale: Programs started from build/ do not lock the files that cargo writes.
# Constraints: A program that is running from build/ cannot be replaced. Stop it first.
# Reference: plans/20261226_161353_native-tool-access.md

EXE := $(if $(filter Windows_NT,$(OS)),.exe)
OUTPUT := $(subst \,/,$(or $(CARGO_TARGET_DIR),target))/release
# Each folder in applications/ builds one program of the same name.
PROGRAMS := $(addsuffix $(EXE),$(notdir $(patsubst %/Cargo.toml,%,$(wildcard applications/*/Cargo.toml))))

.PHONY: build
build:
	cargo build --release --locked
	mkdir -p build
	cp $(addprefix $(OUTPUT)/,$(PROGRAMS)) build/

# Reference: plans/20261227_210151_windows-installer.md
# Reference: plans/20261229_220700_github-actions-releases.md
.PHONY: win win-installer
win:
	sh packaging/win.sh

win-installer:
	sh packaging/win.sh installer

# Reference: plans/20261229_182104_linux-socketcan-gui.md
.PHONY: deb deb-test
deb:
	sh packaging/deb.sh

deb-test:
	sh packaging/deb-name-test.sh

# Purpose: Build docs/index.html from README.md.
PYTHON ?= python
.PHONY: docs
docs:
	$(PYTHON) packaging/docs/build.py
