# Per-run network: one VPC with a single public subnet. Created and destroyed
# with each run, so the account needs no default VPC. All of it is free.

terraform {
  required_providers {
    aws = { source = "hashicorp/aws", version = "~> 5.0" }
  }
}

variable "name" { type = string }
variable "cidr" {
  type    = string
  default = "10.42.0.0/16"
}

variable "instance_types" {
  description = "Instance types the subnet's zone must offer (empty: the first zone)"
  type        = list(string)
  default     = []
}

data "aws_availability_zones" "available" {
  state = "available"
}

data "aws_ec2_instance_type_offerings" "zone" {
  for_each      = toset(var.instance_types)
  location_type = "availability-zone"
  filter {
    name   = "instance-type"
    values = [each.value]
  }
}

locals {
  # Zones that offer every requested type, in the region's zone order.
  zones = [
    for z in data.aws_availability_zones.available.names : z
    if alltrue([for o in data.aws_ec2_instance_type_offerings.zone : contains(o.locations, z)])
  ]
}

resource "aws_vpc" "this" {
  cidr_block           = var.cidr
  enable_dns_hostnames = true
  tags                 = { Name = var.name }
}

resource "aws_internet_gateway" "this" {
  vpc_id = aws_vpc.this.id
  tags   = { Name = var.name }
}

resource "aws_subnet" "public" {
  vpc_id                  = aws_vpc.this.id
  cidr_block              = cidrsubnet(var.cidr, 8, 1)
  availability_zone       = local.zones[0]
  map_public_ip_on_launch = true
  tags                    = { Name = "${var.name}-public" }
}

resource "aws_route_table" "public" {
  vpc_id = aws_vpc.this.id
  route {
    cidr_block = "0.0.0.0/0"
    gateway_id = aws_internet_gateway.this.id
  }
  tags = { Name = "${var.name}-public" }
}

resource "aws_route_table_association" "public" {
  subnet_id      = aws_subnet.public.id
  route_table_id = aws_route_table.public.id
}

output "cidr" {
  value = var.cidr
}

output "vpc_id" {
  value = aws_vpc.this.id
}

output "subnet_id" {
  # Depend on the route so instances start with working internet access.
  value      = aws_subnet.public.id
  depends_on = [aws_route_table_association.public]
}
