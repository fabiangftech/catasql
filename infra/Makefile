# Ephemeral AWS test infrastructure (docs/en/infra/README.md).
#
#   make -C infra all STACK=check     # up → run → collect → down (down always runs)
#   make -C infra down RUN_ID=<id>    # destroy a run left behind
#
# Credentials come from the git-ignored root .env and are never printed.

-include ../.env
export

STACK    ?= check
RUN_ID   ?= $(shell date -u +%Y%m%d%H%M%S)
RUN_DIR  := $(CURDIR)/runs/$(RUN_ID)
TF       := terraform -chdir=stacks/$(STACK)
STATE    := -state=$(RUN_DIR)/terraform.tfstate
AWS_REGION ?= $(or $(AWS_DEFAULT_REGION),us-east-1)
TTL_MINUTES ?= 120
SSH_OPTS := -i $(RUN_DIR)/ssh_key -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=10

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

run:
	@ip=$$(cat $(RUN_DIR)/ip); echo "== run on $$ip"; \
	for i in $$(seq 1 30); do ssh $(SSH_OPTS) ubuntu@$$ip true 2>/dev/null && break; sleep 5; done; \
	cd .. && git ls-files -co --exclude-standard | grep -vE '(^|/)\.env$$|^infra/runs/' \
	  | COPYFILE_DISABLE=1 tar --no-xattrs -czf - -T - | ssh $(SSH_OPTS) ubuntu@$$ip 'mkdir -p catasql && tar -xzf - -C catasql' && \
	ssh $(SSH_OPTS) ubuntu@$$ip 'cd catasql && ./infra/scripts/$(STACK).sh' 2>&1 | tee $(RUN_DIR)/run.log; \
	exit $${PIPESTATUS[0]}

collect:
	@echo "== collect: logs in $(RUN_DIR)"

down: init
	@echo "== down: destroying run $(RUN_ID)"
	@$(TF) destroy -input=false -auto-approve $(STATE) \
	  -var run_id=$(RUN_ID) -var run_dir=$(RUN_DIR) -var allowed_cidr=0.0.0.0/32 -var expires_at=x \
	  -no-color | grep -E "^Destroy complete|Error|│" || true
	@rm -f $(RUN_DIR)/ssh_key
