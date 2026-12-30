<?php
declare(strict_types=1);

namespace Velors\Player;

use Velors\Plugin\PluginBase;
use Velors\World\World;
use Velors\Inventory\Inventory;

final class Player {
    public int $id;
    public string $name;
    public bool $op;
    public int $gamemode;
    public int $dimension;
    public array $position;

    public function __construct(private PluginBase $plugin, array $data) {
        $this->id = (int)($data["id"] ?? 0);
        $this->name = (string)($data["name"] ?? "");
        $this->op = (bool)($data["op"] ?? false);
        $this->gamemode = (int)($data["gamemode"] ?? 0);
        $this->dimension = (int)($data["dimension"] ?? 0);
        $this->position = $data["position"] ?? [];
    }

    public function sendMessage(string $message): void {
        $this->plugin->hostCall("player.send_message",
            ["player" => $this->name, "message" => $message]);
    }

    /** Raw Bedrock packet (header included); needs
     *  packet.send capability + [packets] send allowlist.
     *  Session/auth ids are refused; 64 KiB cap. */
    public function sendRawPacket(string $packet): void {
        $this->plugin->hostCall("player.send_packet",
            ["player" => $this->name,
             "packet_base64" => base64_encode($packet)]);
    }

    public function sendTitle(string $title, string $subtitle = ""): void {
        $this->plugin->hostCall("player.send_title",
            ["player" => $this->name, "title" => $title,
             "subtitle" => $subtitle]);
    }

    public function give(string $item, int $count = 1): void {
        $this->plugin->hostCall("player.give",
            ["player" => $this->name, "item" => $item, "count" => $count]);
    }

    public function teleport(float $x, float $y, float $z): void {
        $this->plugin->hostCall("player.teleport",
            ["player" => $this->name,
             "position" => ["x" => $x, "y" => $y, "z" => $z]]);
    }

    public function kick(string $reason = "Kicked by a plugin"): void {
        $this->plugin->hostCall("player.kick",
            ["player" => $this->name, "reason" => $reason]);
    }

    /** Hide $entity (runtime id or player name) from this
     *  player only (vanish). Queued; the
     *  player.hide_entity before event can cancel it. */
    public function hideEntity(int|string $entity): void {
        $this->plugin->hostCall("player.hide_entity",
            ["player" => $this->name, "entity" => $entity]);
    }

    public function showEntity(int|string $entity): void {
        $this->plugin->hostCall("player.show_entity",
            ["player" => $this->name, "entity" => $entity]);
    }

    public function canSee(int|string $entity): bool {
        return (bool)($this->plugin->hostCall("player.can_see",
            ["player" => $this->name, "entity" => $entity])["can_see"] ?? false);
    }

    public function hiddenEntities(): array {
        return $this->plugin->hostCall("player.hidden_entities",
            ["player" => $this->name])["hidden_entities"] ?? [];
    }

    public function getName(): string { return $this->name; }
    public function getPosition(): array { return $this->position; }
    public function getWorld(): World { return new World($this->plugin, $this->dimension); }
    public function getInventory(): Inventory { return new Inventory($this->plugin, $this->name); }
    public function getHealth(): float {
        return (float)$this->plugin->hostCall("player.health", ["player" => $this->name])["health"];
    }
    public function setHealth(float $health): array {
        return $this->plugin->hostCall("player.set_health", ["player" => $this->name, "health" => $health]);
    }
    public function setGamemode(int $gamemode): array {
        return $this->plugin->hostCall("player.set_gamemode", ["player" => $this->name, "gamemode" => $gamemode]);
    }
    public function getFood(): int {
        return (int)$this->plugin->hostCall("player.food", ["player" => $this->name])["food"];
    }
    public function setFood(int $food): array {
        return $this->plugin->hostCall("player.set_food", ["player" => $this->name, "food" => $food]);
    }
    public function addXp(int $amount): array {
        return $this->plugin->hostCall("player.add_xp", ["player" => $this->name, "amount" => $amount]);
    }
    public function sendActionBar(string $message): void {
        $this->plugin->hostCall("player.send_actionbar", ["player" => $this->name, "message" => $message]);
    }
    public function sendToast(string $title, string $message = ""): void {
        $this->plugin->toast($this, $title, $message);
    }
    public function sendForm(string $title, string $content = "", array $buttons = [], ?callable $onResponse = null): ?int {
        return $this->plugin->simpleForm($this, $title, $content, $buttons, $onResponse);
    }
    public function sendModal(string $title, string $content = "", string $yes = "Yes", string $no = "No", ?callable $onResponse = null): ?int {
        return $this->plugin->modalForm($this, $title, $content, $yes, $no, $onResponse);
    }
    public function sendCustomForm(string $title, array $elements, ?callable $onResponse = null): ?int {
        return $this->plugin->customForm($this, $title, $elements, $onResponse);
    }
    public function setSidebar(string $title, array $lines): void { $this->plugin->sidebar($this, $title, $lines); }
    public function clearSidebar(): void { $this->plugin->clearSidebar($this); }

    public function hasPermission(string $node): bool {
        $r = $this->plugin->hostCall("player.has_permission",
            ["player" => $this->name, "node" => $node, "op" => $this->op]);
        return (bool)($r["result"] ?? false);
    }
}
