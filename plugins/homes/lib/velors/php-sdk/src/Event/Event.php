<?php
declare(strict_types=1);

namespace Velors\Event;

use Velors\Player\Player;
use Velors\Plugin\PluginBase;

final class Event {
    public array $data;
    public ?Player $player = null;

    public function __construct(
        private PluginBase $plugin,
        public string $name,
        array $data,
    ) {
        $this->data = $data;
        if (isset($data["player"]) && is_array($data["player"])) {
            $this->player = new Player($plugin, $data["player"]);
        }
    }

    public function __get(string $key): mixed {
        return $this->data[$key] ?? null;
    }

    public function __set(string $key, mixed $value): void {
        $this->data[$key] = $value;
    }

    public function cancel(): void {
        $this->data["cancelled"] = true;
    }
    public function isCancelled(): bool { return (bool)($this->data["cancelled"] ?? false); }
    public function getPlayer(): ?Player { return $this->player; }
    public function setCancelled(bool $cancelled = true): void { $this->data["cancelled"] = $cancelled; }
}
