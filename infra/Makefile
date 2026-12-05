# Ephemeral AWS test infrastructure (docs/en/infra/README.md).
#
#   make -C infra all STACK=check     # up → run → collect → down (down always runs)
#   make -C infra all STACK=bench     # catasqld + PostgreSQL vs. pgbench; results in runs/<id>/results
#   make -C infra all STACK=bench SCENARIO=profile   # perf profiles of catasqld under pgbench
#   make -C infra down RUN_ID=<id>    # destroy a run left behind
#
# Credentials come from the git-ignored root .env and are never printed.

-include ../.env
export

STACK    ?= check
# Script run on the (load generator) node: infra/scripts/$(SCENARIO).sh.
SCENARIO ?= $(STACK)
# Extra environment for that script, e.g. RUN_ENV="SYSTEMS=catasql RUNS=5".
RUN_ENV  ?=
# Extra environment for the server's setup script (two-node stacks), e.g.
# SERVER_ENV="DATA_FS=xfs".
SERVER_ENV ?=
# A git ref also built on the server (into target/base), for A/B runs.
BASE_REF ?=
# Expanded once: a recursive `?=` re-ran `date` on every use, so `up` and
# `down` could get different ids across a second boundary and leave a run up.
ifndef RUN_ID
RUN_ID   := $(shell date -u +%Y%m%d%H%M%S)
endif
RUN_DIR  := $(CURDIR)/runs/$(RUN_ID)
TF       := terraform -chdir=stacks/$(STACK)
STATE    := -state=$(RUN_DIR)/terraform.tfstate
AWS_REGION ?= $(or $(AWS_DEFAULT_REGION),us-east-1)
TTL_MINUTES ?= 120
SSH_BASE := -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=10
SSH_OPTS := -i $(RUN_DIR)/ssh_key $(SSH_BASE)
SRV_OPTS := -i $(RUN_DIR)/server_ssh_key $(SSH_BASE)
GIT_SHA  := $(shell cd .. && git describe --always --dirty --abbrev=12)
# Uploads the working tree (uncommitted files included, .env never) to $(1).
upload = cd .. && git ls-files -co --exclude-standard | grep -vE '(^|/)\.env$$|^infra/runs/' \
	  | COPYFILE_DISABLE=1 tar --no-xattrs -czf - -T - | ssh $(2) ubuntu@$(1) 'mkdir -p catasql && tar -xzf - -C catasql'
wait_ssh = for i in $$(seq 1 30); do ssh $(2) ubuntu@$(1) true 2>/dev/null && break; sleep 5; done

.PHONY: all plan up run collect down init
SHELL := /bin/bash

all:
	@$(MAKE) --no-print-directory up RUN_ID=$(RUN_ID) && \
	  $(MAKE) --no-print-directory run RUN_ID=$(RUN_ID); rc=$$?; \
	  $(MAKE) --no-print-directory collect RUN_ID=$(RUN_ID); \
	  $(MAKE) --no-print-directory down RUN_ID=$(RUN_ID) || rc=1; \
	  echo "run $(RUN_ID) finished with exit code $$rc (logs: $(RUN_DIR))"; exit $$rc

init:
	@$(TF) init -input=false -upgrade >/dev/null

TF_VARS = -var run_id=$(RUN_ID) -var run_dir=$(RUN_DIR) -var ttl_minutes=$(TTL_MINUTES) \
	  -var allowed_cidr=$$(curl -sf https://checkip.amazonaws.com | tr -d '\n')/32 \
	  -var expires_at=$$(date -u -v+$(TTL_MINUTES)M +%Y-%m-%dT%H:%MZ 2>/dev/null || date -u -d "+$(TTL_MINUTES) min" +%Y-%m-%dT%H:%MZ)

plan: init
	@mkdir -p $(RUN_DIR)
	@$(TF) plan -input=false -no-color $(STATE) $(TF_VARS) | grep -E "Plan:|Error|error|│" || true

up: init
	@mkdir -p $(RUN_DIR)
	@echo "== up: run $(RUN_ID), region $(AWS_REGION)"
	@set -o pipefail; $(TF) apply -input=false -auto-approve -no-color $(STATE) $(TF_VARS) \
	  | grep -E "^Apply complete|Error|│"
	@$(TF) output -no-color $(STATE) -raw public_ip > $(RUN_DIR)/ip
	@grep -qE '^[0-9]+(\.[0-9]+){3}$$' $(RUN_DIR)/ip || { echo "no public IP"; exit 1; }
	@# Two-node stacks: a server next to the node that runs the script.
	@if $(TF) output -no-color $(STATE) -raw server_ip > $(RUN_DIR)/server_ip 2>/dev/null; then \
	  $(TF) output -no-color $(STATE) -raw server_private_ip > $(RUN_DIR)/server_private_ip; \
	else rm -f $(RUN_DIR)/server_ip; fi

run:
	@set -o pipefail; srv_env=; \
	if [ -f $(RUN_DIR)/server_ip ]; then \
	  srv=$$(cat $(RUN_DIR)/server_ip); echo "== server setup on $$srv"; \
	  $(call wait_ssh,$$srv,$(SRV_OPTS)); \
	  ( $(call upload,$$srv,$(SRV_OPTS)) ) && \
	  if [ -n "$(BASE_REF)" ]; then \
	    (cd .. && git archive --prefix=base/ $(BASE_REF)) | ssh $(SRV_OPTS) ubuntu@$$srv 'tar -xf - -C catasql' || exit 1; \
	  fi && \
	  ssh $(SRV_OPTS) ubuntu@$$srv 'cd catasql && SCENARIO=$(SCENARIO) $(SERVER_ENV) ./infra/scripts/$(STACK)-server.sh' 2>&1 | tee $(RUN_DIR)/server.log \
	    || exit 1; \
	  srv_env="CATASQL_HOST=$$(cat $(RUN_DIR)/server_private_ip)"; \
	fi; \
	ip=$$(cat $(RUN_DIR)/ip); echo "== run on $$ip"; \
	$(call wait_ssh,$$ip,$(SSH_OPTS)); \
	( $(call upload,$$ip,$(SSH_OPTS)) ) && \
	if [ -f $(RUN_DIR)/server_ip ]; then \
	  ssh $(SSH_OPTS) ubuntu@$$ip 'umask 077; mkdir -p .ssh; cat > .ssh/server_key' < $(RUN_DIR)/server_ssh_key; \
	fi && \
	ssh $(SSH_OPTS) ubuntu@$$ip "cd catasql && $$srv_env $(RUN_ENV) CATASQL_GIT_SHA=$(GIT_SHA) ./infra/scripts/$(SCENARIO).sh" 2>&1 | tee $(RUN_DIR)/run.log

# Copies each node's ~/catasql/results (if any) into the run folder.
collect:
	@echo "== collect: logs in $(RUN_DIR)"
	@mkdir -p $(RUN_DIR)/results
	@-[ -f $(RUN_DIR)/ip ] && scp -q -r $(SSH_OPTS) ubuntu@$$(cat $(RUN_DIR)/ip):catasql/results/. $(RUN_DIR)/results/ 2>/dev/null
	@-[ -f $(RUN_DIR)/server_ip ] && scp -q -r $(SRV_OPTS) ubuntu@$$(cat $(RUN_DIR)/server_ip):catasql/results/. $(RUN_DIR)/results/ 2>/dev/null
	@true

down: init
	@echo "== down: destroying run $(RUN_ID)"
	@$(TF) destroy -input=false -auto-approve $(STATE) \
	  -var run_id=$(RUN_ID) -var run_dir=$(RUN_DIR) -var allowed_cidr=0.0.0.0/32 -var expires_at=x \
	  -no-color | grep -E "^Destroy complete|Error|│" || true
	@rm -f $(RUN_DIR)/ssh_key $(RUN_DIR)/server_ssh_key
