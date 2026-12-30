<?php
declare(strict_types=1);

require __DIR__ . '/Velors.php';

use Velors\Attributes\Command;
use Velors\Player\Player;
use Velors\Plugin\PluginBase;

final class Homes extends PluginBase {

    private const KV_PREFIX = "homes:";
    private const NAME_MAX = 16;
    private const MOVE_LIMIT = 1.5;
    private const MENU_LIMIT = 100;
    private const LIST_LIMIT = 50;

    private int $maxHomes = 3;
    private int $warmupSeconds = 3;
    private int $cooldownSeconds = 10;
    private string $defaultName = "home";

    /** @var array<string,int> unix time when the cooldown ends, keyed by lower player name */
    private array $cooldownUntil = [];

    /** @var array<string,array{task:?int,name:string}> pending warmups, keyed by lower player name */
    private array $pending = [];

    public function onEnable(): void {
        $this->loadConfig();
        $cap = $this->maxHomes > 0 ? (string)$this->maxHomes : "unlimited";
        $this->logger->info(
            "Homes enabled: max {$cap} per player, warmup {$this->warmupSeconds}s, cooldown {$this->cooldownSeconds}s"
        );
    }

    public function onDisable(): void {
        foreach ($this->pending as $entry) {
            if ($entry["task"] !== null) {
                try {
                    $this->scheduler->cancel($entry["task"]);
                } catch (\Throwable) {
                }
            }
        }
        $this->pending = [];
    }

    #[Command("sethome", description: "Save your current position as a home",
              usage: "/sethome [name]", permission: "homes.use")]
    public function commandSetHome($sender, array $args): string {
        if (!$this->isPlayer($sender)) {
            return "This command can only be used in-game.";
        }
        $raw = trim((string)($args[0] ?? ""));
        $name = $raw === "" ? $this->defaultName : $this->normalizeName($raw);
        if ($name === null) {
            return $this->msg("&cHome names are 1-" . self::NAME_MAX . " characters: a-z, 0-9, _ and -.");
        }
        $pos = $sender->position;
        if (!is_array($pos) || !isset($pos["x"], $pos["y"], $pos["z"])) {
            return $this->msg("&cCould not read your position. Try again.");
        }
        $homes = $this->loadHomes($sender->name);
        $exists = isset($homes[$name]);
        if (!$exists && $this->maxHomes > 0 && count($homes) >= $this->maxHomes) {
            return $this->msg(
                "&cYou already have {$this->maxHomes} homes. Delete one with /delhome <name>."
            );
        }
        $homes[$name] = [
            "x" => round((float)$pos["x"], 3),
            "y" => round((float)$pos["y"], 3),
            "z" => round((float)$pos["z"], 3),
            "dimension" => (int)($sender->dimension ?? 0),
        ];
        $this->saveHomes($sender->name, $homes);
        $this->logger->info($sender->name . ($exists ? " updated" : " set") . " home '{$name}'");
        return $this->msg(
            ($exists ? "&aHome &f{$name}&a updated." : "&aHome &f{$name}&a set.")
            . " &7Use /home {$name} to return."
        );
    }

    #[Command("home", description: "Teleport to a saved home",
              usage: "/home [name]", permission: "homes.use")]
    public function commandHome($sender, array $args): string {
        if (!$this->isPlayer($sender)) {
            return "This command can only be used in-game.";
        }
        $homes = $this->loadHomes($sender->name);
        if ($homes === []) {
            return $this->msg("&cYou have no homes yet. Use /sethome to set one.");
        }
        $raw = trim((string)($args[0] ?? ""));
        if ($raw !== "") {
            $name = $this->normalizeName($raw);
            if ($name === null || !isset($homes[$name])) {
                return $this->msg(
                    "&cHome &f" . $this->shownName($raw) . "&c not found. Use /homes to list your homes."
                );
            }
            return $this->startTeleport($sender, $name, $homes[$name]);
        }
        if (isset($homes[$this->defaultName])) {
            return $this->startTeleport($sender, $this->defaultName, $homes[$this->defaultName]);
        }
        if (count($homes) === 1) {
            $name = (string)array_key_first($homes);
            return $this->startTeleport($sender, $name, $homes[$name]);
        }
        return $this->openMenu($sender, $homes);
    }

    #[Command("delhome", description: "Delete a saved home",
              usage: "/delhome <name>", permission: "homes.use")]
    public function commandDelHome($sender, array $args): string {
        if (!$this->isPlayer($sender)) {
            return "This command can only be used in-game.";
        }
        $raw = trim((string)($args[0] ?? ""));
        $name = $this->normalizeName($raw);
        $homes = $this->loadHomes($sender->name);
        if ($name === null || !isset($homes[$name])) {
            return $this->msg(
                "&cHome &f" . $this->shownName($raw) . "&c not found. Use /homes to list your homes."
            );
        }
        unset($homes[$name]);
        $this->saveHomes($sender->name, $homes);
        return $this->msg("&aHome &f{$name}&a deleted.");
    }

    #[Command("homes", description: "List your saved homes",
              usage: "/homes", permission: "homes.use")]
    public function commandHomes($sender, array $args): string {
        if (!$this->isPlayer($sender)) {
            return "This command can only be used in-game.";
        }
        $homes = $this->loadHomes($sender->name);
        if ($homes === []) {
            return $this->msg("&7You have no homes. Use /sethome [name] to set one.");
        }
        ksort($homes);
        $total = count($homes);
        $sender->sendMessage($this->msg("&bYour homes (&f{$total}&b):"));
        foreach (array_slice($homes, 0, self::LIST_LIMIT, true) as $name => $home) {
            $sender->sendMessage(
                $this->msg("&7- &f{$name} &7" . $this->coords($home))
            );
        }
        if ($total > self::LIST_LIMIT) {
            $more = $total - self::LIST_LIMIT;
            $sender->sendMessage(
                $this->msg("&7... and &f{$more}&7 more. Use /home <name> to go to one.")
            );
        }
        return "";
    }

    #[Command("homesreload", description: "Reload the Homes config",
              usage: "/homesreload", permission: "homes.admin")]
    public function commandReload($sender, array $args): string {
        $this->loadConfig();
        return $this->msg("&aHomes config reloaded.");
    }

    private function openMenu(Player $sender, array $homes): string {
        $names = array_keys($homes);
        sort($names);
        if (count($names) > self::MENU_LIMIT) {
            return $this->msg(
                "&eYou have too many homes for the menu. Use &f/home <name>&e."
            );
        }
        $buttons = [];
        foreach ($names as $name) {
            $buttons[] = "{$name}  (" . $this->coords($homes[$name]) . ")";
        }
        $this->simpleForm(
            $sender,
            "Your homes",
            "Choose a home to teleport to.",
            $buttons,
            function (Player $player, mixed $response) use ($names, $homes): void {
                if ($response === null || !is_numeric($response)) {
                    return;
                }
                $index = (int)$response;
                if (!isset($names[$index])) {
                    return;
                }
                $name = (string)$names[$index];
                try {
                    $reply = $this->startTeleport($player, $name, $homes[$name]);
                    if ($reply !== "") {
                        $player->sendMessage($reply);
                    }
                } catch (\Throwable) {
                }
            }
        );
        return "";
    }

    private function startTeleport(Player $sender, string $name, array $home): string {
        $key = strtolower($sender->name);
        $now = time();
        if (isset($this->cooldownUntil[$key]) && $this->cooldownUntil[$key] > $now) {
            $left = $this->cooldownUntil[$key] - $now;
            return $this->msg("&ePlease wait &f{$left}s&e before teleporting again.");
        }
        if ((int)($sender->dimension ?? 0) !== (int)$home["dimension"]) {
            return $this->msg(
                "&cHome &f{$name}&c is in another dimension ("
                . $this->dimensionName((int)$home["dimension"])
                . "). Cross-dimension teleport is not available yet."
            );
        }
        $this->cancelPending($key);
        if ($this->warmupSeconds <= 0) {
            return $this->teleportNow($sender, $name, $home);
        }
        $expected = $sender->position;
        $senderName = $sender->name;
        $task = $this->scheduler->runLater(
            function () use ($key, $senderName, $name, $home, $expected): void {
                unset($this->pending[$key]);
                try {
                    $record = $this->hostCall("player.get", ["player" => $senderName]);
                } catch (\Throwable) {
                    return; // player left while warming up
                }
                $pos = $record["position"] ?? null;
                if (!is_array($pos) || $this->distance($pos, $expected) > self::MOVE_LIMIT) {
                    $this->tell($key, $this->msg("&eTeleport to &f{$name}&e cancelled: you moved."));
                    return;
                }
                if ((int)($record["dimension"] ?? 0) !== (int)$home["dimension"]) {
                    $this->tell($key, $this->msg("&eTeleport to &f{$name}&e cancelled: dimension changed."));
                    return;
                }
                $reply = $this->teleportNow(new Player($this, $record), $name, $home);
                if ($reply !== "") {
                    $this->tell($key, $reply);
                }
            },
            $this->warmupSeconds * 20
        );
        $this->pending[$key] = ["task" => $task, "name" => $name];
        $sender->sendActionBar(
            $this->msg("&eTeleporting to &f{$name}&e in {$this->warmupSeconds}s. Do not move.")
        );
        return "";
    }

    private function cancelPending(string $key): void {
        if (!isset($this->pending[$key])) {
            return;
        }
        $task = $this->pending[$key]["task"];
        unset($this->pending[$key]);
        if ($task !== null) {
            try {
                $this->scheduler->cancel($task);
            } catch (\Throwable) {
            }
        }
    }

    private function teleportNow(Player $player, string $name, array $home): string {
        try {
            $this->hostCall("player.teleport", [
                "player" => $player->name,
                "position" => [
                    "x" => (float)$home["x"],
                    "y" => (float)$home["y"],
                    "z" => (float)$home["z"],
                ],
            ]);
        } catch (\Throwable $e) {
            return $this->msg("&cTeleport failed: " . $e->getMessage());
        }
        $this->cooldownUntil[strtolower($player->name)] = time() + $this->cooldownSeconds;
        $player->sendActionBar($this->msg("&aTeleported to home &f{$name}&a."));
        return $this->msg("&aTeleported to home &f{$name}&a.");
    }

    private function tell(string $key, string $message): void {
        try {
            $this->hostCall("player.send_message", ["player" => $key, "message" => $message]);
        } catch (\Throwable) {
        }
    }

    private function isPlayer(mixed $sender): bool {
        return $sender instanceof Player
            && $sender->name !== "CONSOLE"
            && is_array($sender->position)
            && $sender->position !== [];
    }

    private function normalizeName(string $raw): ?string {
        $name = strtolower(trim($raw));
        if ($name === "" || strlen($name) > self::NAME_MAX) {
            return null;
        }
        if (preg_match('/^[a-z0-9_-]+$/', $name) !== 1) {
            return null;
        }
        return $name;
    }

    private function shownName(string $raw): string {
        $raw = trim($raw);
        return strlen($raw) > 32 ? substr($raw, 0, 32) . "..." : $raw;
    }

    private function loadConfig(): void {
        $c = $this->getConfig();
        $this->maxHomes = $this->configInt($c, "max_homes", 3, 0, 1000);
        $this->warmupSeconds = $this->configInt($c, "warmup_seconds", 3, 0, 60);
        $this->cooldownSeconds = $this->configInt($c, "cooldown_seconds", 10, 0, 3600);
        $name = $this->normalizeName((string)($c["default_home_name"] ?? "home"));
        $this->defaultName = $name ?? "home";
    }

    /** Read an integer config key; a missing or malformed value uses the default. */
    private function configInt(array $c, string $key, int $default, int $min, int $max): int {
        $v = $c[$key] ?? null;
        if (is_int($v)) {
            $n = $v;
        } elseif (is_float($v) && is_finite($v)) {
            $n = (int)$v;
        } elseif (is_string($v) && preg_match('/^-?\d+$/', trim($v)) === 1) {
            $n = (int)trim($v);
        } else {
            $n = $default;
        }
        return max($min, min($max, $n));
    }

    private function loadHomes(string $player): array {
        try {
            $value = $this->kvGet(self::KV_PREFIX . strtolower($player), []);
        } catch (\Throwable) {
            return [];
        }
        if (!is_array($value)) {
            return [];
        }
        $homes = [];
        foreach ($value as $name => $home) {
            $key = $this->normalizeName((string)$name);
            if ($key === null || !is_array($home)) {
                continue;
            }
            $x = $home["x"] ?? null;
            $y = $home["y"] ?? null;
            $z = $home["z"] ?? null;
            if (!is_numeric($x) || !is_numeric($y) || !is_numeric($z)) {
                continue;
            }
            $fx = (float)$x;
            $fy = (float)$y;
            $fz = (float)$z;
            if (!is_finite($fx) || !is_finite($fy) || !is_finite($fz)) {
                continue;
            }
            $homes[$key] = [
                "x" => $fx,
                "y" => $fy,
                "z" => $fz,
                "dimension" => (int)($home["dimension"] ?? 0),
            ];
        }
        return $homes;
    }

    private function saveHomes(string $player, array $homes): void {
        $this->kvSet(self::KV_PREFIX . strtolower($player), $homes);
    }

    private function distance(array $a, array $b): float {
        $dx = (float)($a["x"] ?? 0) - (float)($b["x"] ?? 0);
        $dy = (float)($a["y"] ?? 0) - (float)($b["y"] ?? 0);
        $dz = (float)($a["z"] ?? 0) - (float)($b["z"] ?? 0);
        return sqrt($dx * $dx + $dy * $dy + $dz * $dz);
    }

    private function coords(array $home): string {
        return sprintf(
            "%.1f, %.1f, %.1f (%s)",
            (float)$home["x"],
            (float)$home["y"],
            (float)$home["z"],
            $this->dimensionName((int)($home["dimension"] ?? 0))
        );
    }

    private function dimensionName(int $dimension): string {
        return match ($dimension) {
            0 => "overworld",
            1 => "nether",
            2 => "the end",
            default => "dimension {$dimension}",
        };
    }

    private function msg(string $text): string {
        return preg_replace('/&([0-9a-fk-or])/i', "\u{00a7}$1", $text) ?? $text;
    }
}

(new Homes())->run();
