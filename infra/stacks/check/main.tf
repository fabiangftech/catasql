# Stack `check`: one build machine that runs the full local test loop
# (fmt, clippy, tests, kill -9 cycles) on the uploaded working tree.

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
variable "instance_type" {
  type    = string
  default = "c7i.2xlarge" # 8 vCPU, 16 GiB
}
variable "ttl_minutes" {
  type    = number
  default = 120
}

# Region and credentials come from the environment (the Makefile loads ../.env).
provider "aws" {
  default_tags {
    tags = {
      project    = "catasql"
      stack      = "check"
      run_id     = var.run_id
      expires_at = var.expires_at
    }
  }
}

module "network" {
  source = "../../modules/network"
  name   = "catasql-check-${var.run_id}"
}

module "node" {
  source        = "../../modules/node"
  name          = "catasql-check-${var.run_id}"
  instance_type = var.instance_type
  allowed_cidr  = var.allowed_cidr
  ttl_minutes   = var.ttl_minutes
  vpc_id        = module.network.vpc_id
  subnet_id     = module.network.subnet_id
}

resource "local_sensitive_file" "ssh_key" {
  content         = module.node.private_key
  filename        = "${var.run_dir}/ssh_key"
  file_permission = "0600"
}

output "public_ip" {
  value = module.node.public_ip
}
