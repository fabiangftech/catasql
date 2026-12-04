# ADR 0011 — Pruebas pesadas en EC2 efímeras de AWS administradas con Terraform

- Estado: Aceptada
- Fecha: 2026-12-04

## Contexto
Las pruebas de caídas y durabilidad, Jepsen, las pruebas de larga duración (soak), las campañas de fuzzing y los macro benchmarks necesitan discos reales, varias máquinas y hardware estable. Los runners compartidos de CI tienen demasiado ruido y son demasiado pequeños para esto, y las máquinas permanentes cuestan aunque estén ociosas y arrastran estado entre ejecuciones.

## Decisión
- Las pruebas pesadas corren en **instancias EC2 temporales en AWS**, creadas y destruidas por ejecución con **Terraform**.
- Todo el código de infraestructura vive en **`infra/`** (`modules/`, `stacks/`, `scripts/`, `images/`).
- Credenciales:
  - **En local:** `.env` en la raíz del repo, ignorado por git.
  - **En CI:** GitHub OIDC → rol IAM. Sin llaves de larga duración.
- Protecciones:
  - `terraform destroy` en un trap;
  - temporizador de auto-terminación en la instancia;
  - etiquetas `expires_at` + un job reaper;
  - una alarma de presupuesto.
- Los benchmarks usan instancias on-demand de tipo fijo. Los trabajos tolerantes a fallos (fuzz, stress) usan spot.

## Alternativas consideradas
| Opción | Por qué no |
|---|---|
| Solo runners hospedados de GitHub | Vecinos ruidosos, sin NVMe de instance store, sin clústeres multinodo |
| Runners self-hosted permanentes | Costo ocioso; estado que pasa de una ejecución a otra |
| Kubernetes (EKS) | Capa extra que distorsiona las mediciones de disco y red; más cosas que operar |
| VMs locales / Docker | No representativo para fsync, particiones de red ni rendimiento |

## Consecuencias
- Las ejecuciones son reproducibles: misma AMI, tipo de instancia y SHA del binario.
- Cada reporte registra los metadatos de infraestructura.
- El bucket de estado de Terraform, el bucket de artefactos y el reaper son los únicos recursos de larga duración.
- Hay que monitorear el costo de AWS. Los stacks nocturnos se dimensionan para mantenerse dentro del presupuesto.
