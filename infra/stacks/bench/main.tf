# Stack `bench`: one catasqld server on local NVMe and one load generator
# in the same subnet (docs/en/infra/README.md). The server also runs a
# stock PostgreSQL on the same disk, as the reference.

terraform {
  required_version = ">= 1.5"
  required_providers {
    aws   = { source = "hashicorp/aws", version = "~> 5.0" }
    tls   = { source = "hashicorp/tls", version = "~> 4.0" }
    local = { source = "hashicorp/local", version = "~> 2.0" }
  }
}

variable "run_id" { type = string }
variable "run_dir" { type = string }
variable "allowed_cidr" { type = string }
variable "expires_at" { type = string }
variable "server_type" {
  type    = string
  default = "i4i.2xlarge" # 8 vCPU, 64 GiB, 1x1875 GB local NVMe
}
variable "loadgen_type" {
  type    = string
  default = "c7i.2xlarge" # 8 vCPU, 16 GiB
}
variable "ttl_minutes" {
  type    = number
  default = 150
}

provider "aws" {
  default_tags {
    tags = {
      project    = "catasql"
      stack      = "bench"
      run_id     = var.run_id
      expires_at = var.expires_at
    }
  }
}

module "network" {
  source         = "../../modules/network"
  name           = "catasql-bench-${var.run_id}"
  instance_types = [var.server_type, var.loadgen_type]
}

# Server and load generator in one rack, so network latency is low and the
# same from run to run (latency-bound cases depend on it).
resource "aws_placement_group" "bench" {
  name     = "catasql-bench-${var.run_id}"
  strategy = "cluster"
}

module "server" {
  source          = "../../modules/node"
  placement_group = aws_placement_group.bench.name
  name            = "catasql-bench-server-${var.run_id}"
  instance_type   = var.server_type
  allowed_cidr    = var.allowed_cidr
  ttl_minutes     = var.ttl_minutes
  vpc_id          = module.network.vpc_id
  subnet_id       = module.network.subnet_id
}

module "loadgen" {
  source          = "../../modules/node"
  placement_group = aws_placement_group.bench.name
  name            = "catasql-bench-loadgen-${var.run_id}"
  instance_type   = var.loadgen_type
  allowed_cidr    = var.allowed_cidr
  ttl_minutes     = var.ttl_minutes
  vpc_id          = module.network.vpc_id
  subnet_id       = module.network.subnet_id
}

# catasqld (5432) and PostgreSQL (5433), reachable from inside the VPC only.
resource "aws_vpc_security_group_ingress_rule" "sql" {
  security_group_id = module.server.security_group_id
  cidr_ipv4         = module.network.cidr
  from_port         = 5432
  to_port           = 5433
  ip_protocol       = "tcp"
}

# SSH from the load generator, so scenarios can drive the server (perf).
resource "aws_vpc_security_group_ingress_rule" "ssh" {
  security_group_id = module.server.security_group_id
  cidr_ipv4         = module.network.cidr
  from_port         = 22
  to_port           = 22
  ip_protocol       = "tcp"
}

# ICMP from the load generator, which records the round-trip time (ping).
resource "aws_vpc_security_group_ingress_rule" "icmp" {
  security_group_id = module.server.security_group_id
  cidr_ipv4         = module.network.cidr
  from_port         = -1
  to_port           = -1
  ip_protocol       = "icmp"
}

# Both nodes get the same key: modules generate one each, so write both.
resource "local_sensitive_file" "ssh_key" {
  content         = module.loadgen.private_key
  filename        = "${var.run_dir}/ssh_key"
  file_permission = "0600"
}

resource "local_sensitive_file" "server_ssh_key" {
  content         = module.server.private_key
  filename        = "${var.run_dir}/server_ssh_key"
  file_permission = "0600"
}

output "public_ip" {
  value = module.loadgen.public_ip
}

output "server_ip" {
  value = module.server.public_ip
}

output "server_private_ip" {
  value = module.server.private_ip
}
