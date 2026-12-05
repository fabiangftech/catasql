# One ephemeral EC2 node reachable over SSH from a single CIDR.
#
# Guard rails:
# - every resource carries the provider default tags (project, stack, run_id, expires_at);
# - the instance powers itself off after `ttl_minutes`, and power-off means
#   terminate, so a failed `terraform destroy` cannot leave it running.

terraform {
  required_providers {
    aws = { source = "hashicorp/aws", version = "~> 5.0" }
    tls = { source = "hashicorp/tls", version = "~> 4.0" }
  }
}

variable "name" { type = string }
variable "instance_type" { type = string }
variable "allowed_cidr" { type = string }
variable "ttl_minutes" { type = number }
variable "vpc_id" { type = string }
variable "subnet_id" { type = string }
variable "disk_gb" {
  type    = number
  default = 40
}

# A cluster placement group keeps nodes in one rack: low, steady latency.
variable "placement_group" {
  type    = string
  default = null
}

data "aws_ami" "ubuntu" {
  most_recent = true
  owners      = ["099720109477"] # Canonical
  filter {
    name   = "name"
    values = ["ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-amd64-server-*"]
  }
}

resource "tls_private_key" "ssh" {
  algorithm = "ED25519"
}

resource "aws_key_pair" "ssh" {
  key_name   = var.name
  public_key = tls_private_key.ssh.public_key_openssh
}

resource "aws_security_group" "node" {
  name   = var.name
  vpc_id = var.vpc_id

  ingress {
    description = "SSH from the operator only"
    from_port   = 22
    to_port     = 22
    protocol    = "tcp"
    cidr_blocks = [var.allowed_cidr]
  }

  egress {
    from_port   = 0
    to_port     = 0
    protocol    = "-1"
    cidr_blocks = ["0.0.0.0/0"]
  }
}

resource "aws_instance" "node" {
  ami                                  = data.aws_ami.ubuntu.id
  instance_type                        = var.instance_type
  key_name                             = aws_key_pair.ssh.key_name
  subnet_id                            = var.subnet_id
  placement_group                      = var.placement_group
  vpc_security_group_ids               = [aws_security_group.node.id]
  associate_public_ip_address          = true
  instance_initiated_shutdown_behavior = "terminate"

  root_block_device {
    volume_size = var.disk_gb
    volume_type = "gp3"
  }

  metadata_options {
    http_tokens = "required" # IMDSv2 only
  }

  # Dead-man switch: power off (= terminate) after the TTL, whatever happens.
  user_data = <<-EOT
    #!/bin/bash
    shutdown -h +${var.ttl_minutes}
  EOT

  tags = { Name = var.name }
}

output "public_ip" {
  value = aws_instance.node.public_ip
}

output "private_ip" {
  value = aws_instance.node.private_ip
}

output "security_group_id" {
  value = aws_security_group.node.id
}

output "private_key" {
  value     = tls_private_key.ssh.private_key_openssh
  sensitive = true
}
