<?php
declare(strict_types=1);

namespace Velors\World;

use Velors\Plugin\PluginBase;

/** Dimension-aware block access. World spawn is Overworld-only. */
final class World {
    public function __construct(private PluginBase $plugin, public int $dimension = 0) {}
    public function getBlock(int $x, int $y, int $z): array {
        return $this->plugin->hostCall("world.get_block", ["x" => $x, "y" => $y, "z" => $z, "dimension" => $this->dimension]);
    }
    public function setBlock(int $x, int $y, int $z, string $block): array {
        return $this->plugin->hostCall("world.set_block", ["position" => compact("x", "y", "z"), "block" => $block, "dimension" => $this->dimension]);
    }
    public function getSpawn(): array {
        return $this->plugin->hostCall("world.get_spawn", ["dimension" => $this->dimension])["position"];
    }
    public function setSpawn(float $x, float $y, float $z): array {
        return $this->plugin->hostCall("world.set_spawn", ["position" => compact("x", "y", "z"), "dimension" => $this->dimension]);
    }
    public function getBiome(int $x, int $z): array {
        return $this->plugin->hostCall("world.get_biome", ["x" => $x, "z" => $z, "dimension" => $this->dimension]);
    }
}
