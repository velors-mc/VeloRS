<?php
declare(strict_types=1);

namespace Velors\Inventory;

use Velors\Plugin\PluginBase;

final class Inventory {
    public function __construct(private PluginBase $plugin, private string $player) {}
    public function getContents(): array {
        return $this->plugin->hostCall("player.inventory", ["player" => $this->player])["inventory"];
    }
    public function setItem(int $slot, string $item, int $count = 1): array {
        return $this->plugin->hostCall("inventory.set_item", ["player" => $this->player, "slot" => $slot, "item" => $item, "count" => $count]);
    }
    /** Full item in one slot (0-35 inv, 36-39 armor, 40 offhand) or null. */
    public function getItem(int $slot): ?array {
        return $this->plugin->hostCall("inventory.get_item", ["player" => $this->player, "slot" => $slot])["item"];
    }
    /** Place a full stack array as read by getItem/getContents. */
    public function setFullItem(int $slot, array $stack): array {
        return $this->plugin->hostCall("inventory.set_full_item", array_merge($stack, ["player" => $this->player, "slot" => $slot]));
    }
    public function addItem(string $item, int $count = 1): array {
        return $this->plugin->hostCall("player.give", ["player" => $this->player, "item" => $item, "count" => $count]);
    }
    public function removeItem(string $item, int $count = 1): array {
        return $this->plugin->hostCall("inventory.remove_item", ["player" => $this->player, "item" => $item, "count" => $count]);
    }
    public function clear(): array {
        return $this->plugin->hostCall("inventory.clear", ["player" => $this->player]);
    }
}
