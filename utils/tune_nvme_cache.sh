#!/bin/bash
# ==============================================================================
# Linux Virtual Memory Kernel Cache Tuning for NVMe SSD Lifespan Preservation
# Target: Orange Pi RV2 (RISC-V 64-bit, 8GB LPDDR4, 1TB NVMe SSD)
#
# Rationale:
# Extends dirty page residency in RAM to allow kernel writeback coalescing,
# reducing fragmented 4KB page writes and mitigating SSD write amplification (TBW).
# ==============================================================================

set -euo pipefail

SYSCTL_CONF="/etc/sysctl.d/99-nvme-cache.conf"

echo "=== Current Linux VM Dirty Page Settings ==="
sysctl vm.dirty_expire_centisecs vm.dirty_writeback_centisecs vm.dirty_background_ratio vm.dirty_ratio || true

echo ""
echo "Applying optimized VM dirty page writeback settings for NVMe flash preservation..."

# Check root privilege
if [ "$(id -u)" -ne 0 ]; then
    SUDO="sudo"
else
    SUDO=""
fi

$SUDO tee "$SYSCTL_CONF" > /dev/null << 'EOF'
# Optimized Linux Virtual Memory Settings for NVMe Write Wear Reduction
# Target: Orange Pi RV2 Trading Appliance (8GB LPDDR4)

# Keep dirty pages in RAM for up to 60 seconds before queueing for writeout (6,000 centisecs)
vm.dirty_expire_centisecs = 6000

# Wake kernel background flusher thread every 15 seconds (1,500 centisecs)
vm.dirty_writeback_centisecs = 1500

# Background writeout begins when dirty memory reaches 5% of available RAM (~400 MB)
vm.dirty_background_ratio = 5

# Synchronous write throttling if dirty memory reaches 10% of available RAM (~800 MB)
vm.dirty_ratio = 10
EOF

# Load the sysctl file into running kernel
$SUDO sysctl -p "$SYSCTL_CONF"

echo ""
echo "=== New Active VM Dirty Page Settings ==="
sysctl vm.dirty_expire_centisecs vm.dirty_writeback_centisecs vm.dirty_background_ratio vm.dirty_ratio

echo ""
echo "Persistent configuration written to: $SYSCTL_CONF"
echo "NVMe cache tuning complete."
