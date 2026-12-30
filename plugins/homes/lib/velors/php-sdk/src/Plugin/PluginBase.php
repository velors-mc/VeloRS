<?php
declare(strict_types=1);

namespace Velors\Plugin;

use Velors\Attributes\Command;
use Velors\Attributes\On;
use Velors\Event\Event;
use Velors\Logging\Logger;
use Velors\Player\Player;
use Velors\Scheduling\Scheduler;
use Velors\World\World;

abstract class PluginBase {
    public Logger $logger;
    public Scheduler $scheduler;
    public array $info = [];
    public array $config = [];

    private int $nextId = 1;
    private array $pending = [];
    private array $tasks = [];
    private int $taskSeq = 0;
    private array $services = [];
    private array $listeners = [];
    private array $commands = [];
    private array $formCallbacks = [];

    public function __construct() {
        $this->logger = new Logger($this);
        $this->scheduler = new Scheduler($this);
    }

    public function onLoad(): void {}
    public function onEnable(): void {}
    public function onDisable(): void {}

    // -- host API --
    public function hostCall(string $call, array $args = []): array {
        $id = $this->nextId++;
        $this->send(["jsonrpc" => "2.0", "id" => $id,
                     "method" => "host.call",
                     "params" => ["call" => $call, "args" => $args]]);
        while (true) {
            $msg = null;
            foreach ($this->pending as $i => $queued) {
                if (($queued["id"] ?? null) === $id && !isset($queued["method"])) {
                    $msg = $queued;
                    array_splice($this->pending, $i, 1);
                    break;
                }
            }
            $msg ??= $this->readMessage();
            if ($msg === null) {
                throw new \RuntimeException("server closed the plugin pipe");
            }
            if (($msg["id"] ?? null) === $id && !isset($msg["method"])) {
                if (isset($msg["error"])) {
                    throw new \RuntimeException(
                        $msg["error"]["message"] ?? $call);
                }
                $result = $msg["result"] ?? [];
                return is_array($result) ? $result : ["value" => $result];
            }
            if (isset($msg["method"])) {
                try {
                    $result = $this->dispatch(
                        $msg["method"], $msg["params"] ?? [],
                        $this->listeners, $this->commands);
                } catch (\Throwable $e) {
                    $result = ["error" => $e->getMessage()];
                }
                if (isset($msg["id"])) {
                    $this->send(["jsonrpc" => "2.0", "id" => $msg["id"],
                                 "result" => $result]);
                }
                continue;
            }
            $this->pending[] = $msg;
        }
    }

    public function broadcast(string $message): void {
        $this->hostCall("broadcast", ["message" => $message]);
    }

    public function serverInfo(): array {
        return $this->hostCall("server.info");
    }

    /** @return Player[] */
    public function players(): array {
        $list = $this->hostCall("players.list");
        return array_map(fn($p) => new Player($this, $p), $list);
    }

    public function getPlayer(string $name): Player {
        return new Player($this, $this->hostCall("player.get", ["player" => $name]));
    }
    /** @return Player[] */
    public function getOnlinePlayers(): array { return $this->players(); }
    public function getWorld(int $dimension = 0): World { return new World($this, $dimension); }
    public function eventInfo(string $event): array { return $this->hostCall("events.info", ["event" => $event]); }
    public function eventCounts(): array { return $this->hostCall("events.counts"); }

    public function getConfig(): array {
        $this->config = $this->hostCall("config.get");
        return $this->config;
    }

    public function kvGet(string $key, mixed $default = null): mixed {
        $v = $this->hostCall("kv.get", ["key" => $key])["value"] ?? null;
        return $v === null ? $default : $v;
    }

    public function kvSet(string $key, mixed $value): void {
        $this->hostCall("kv.set", ["key" => $key, "value" => $value]);
    }

    public function kvHas(string $key): bool {
        return (bool)($this->hostCall("kv.has", ["key" => $key])["has"] ?? false);
    }

    public function kvClear(): void {
        $this->hostCall("kv.clear", []);
    }

    /** Read a text file from this plugin's data folder. */
    public function fileRead(string $path): ?string {
        return $this->hostCall("files.read", ["path" => $path])["content"] ?? null;
    }

    public function fileWrite(string $path, string $content): void {
        $this->hostCall("files.write", ["path" => $path, "content" => $content]);
    }

    public function fileList(string $path = ""): array {
        return $this->hostCall("files.list", ["path" => $path])["entries"] ?? [];
    }

    public function fileExists(string $path): bool {
        return (bool)($this->hostCall("files.exists", ["path" => $path])["exists"] ?? false);
    }

    public function fileDelete(string $path): void {
        $this->hostCall("files.delete", ["path" => $path]);
    }

    public function serviceExists(string $name): bool {
        return (bool)($this->hostCall("services.exists", ["name" => $name])["exists"] ?? false);
    }

    public function unregisterService(string $name): void {
        $this->hostCall("services.unregister", ["name" => $name]);
    }

    public function registerService(string $name, callable $fn,
                                    string $version = "1.0",
                                    int $priority = 0): void {
        $this->services[$name] = $fn;
        $this->hostCall("services.register",
            ["name" => $name, "version" => $version,
             "priority" => $priority]);
    }

    public function callService(string $name, string $method,
                                mixed $payload = null): array {
        return $this->hostCall("services.call",
            ["name" => $name, "method" => $method, "payload" => $payload]);
    }

    // -- UI + plugin AI --------------------------------------
    private function sendForm(string $player, array $form,
                              ?callable $onResponse): ?int {
        $r = $this->hostCall("player.send_form",
            array_merge(["player" => $player], $form));
        $id = isset($r["form_id"]) ? (int)$r["form_id"] : null;
        if ($onResponse !== null && $id !== null) {
            $this->formCallbacks[$id] = $onResponse;
        }
        return $id;
    }

    public function simpleForm(Player|string $player, string $title,
                               string $content = "",
                               array $buttons = [],
                               ?callable $onResponse = null): ?int {
        return $this->sendForm(
            $player instanceof Player ? $player->name : $player,
            ["type" => "simple", "title" => $title,
             "content" => $content, "buttons" => $buttons],
            $onResponse);
    }

    public function modalForm(Player|string $player, string $title,
                              string $content = "",
                              string $button1 = "Yes",
                              string $button2 = "No",
                              ?callable $onResponse = null): ?int {
        return $this->sendForm(
            $player instanceof Player ? $player->name : $player,
            ["type" => "modal", "title" => $title,
             "content" => $content, "button1" => $button1,
             "button2" => $button2], $onResponse);
    }

    public function customForm(Player|string $player, string $title,
                               array $elements,
                               ?callable $onResponse = null): ?int {
        return $this->sendForm(
            $player instanceof Player ? $player->name : $player,
            ["type" => "custom", "title" => $title,
             "elements" => $elements], $onResponse);
    }

    public function sidebar(Player|string $player, string $title,
                            array $lines): void {
        $this->hostCall("ui.sidebar", [
            "player" => $player instanceof Player
                ? $player->name : $player,
            "title" => $title, "lines" => array_values($lines)]);
    }

    public function clearSidebar(Player|string $player): void {
        $this->hostCall("ui.clear_sidebar", [
            "player" => $player instanceof Player
                ? $player->name : $player]);
    }

    public function bossbar(string $id, string $title,
                            float $health = 1.0,
                            string $color = "purple",
                            string $overlay = "progress",
                            ?array $players = null): void {
        $args = ["id" => $id, "title" => $title,
                 "health" => $health, "color" => $color,
                 "overlay" => $overlay];
        if ($players !== null) {
            $args["players"] = $players;
        }
        $this->hostCall("bossbar.show", $args);
    }

    public function hideBossbar(string $id): void {
        $this->hostCall("bossbar.hide", ["id" => $id]);
    }

    public function customUi(Player|string $player, string $screen,
                             array $data = []): void {
        $this->hostCall("ui.custom", [
            "player" => $player instanceof Player
                ? $player->name : $player,
            "screen" => $screen, "data" => $data]);
    }

    public function toast(Player|string $player, string $title,
                          string $message = ""): void {
        $this->hostCall("player.send_toast", [
            "player" => $player instanceof Player
                ? $player->name : $player,
            "title" => $title, "message" => $message]);
    }

    public function registerAi(string $name, array $goals): array {
        return $this->hostCall("ai.register",
            ["name" => $name, "goals" => $goals]);
    }

    public function registerAiBase(string $name, string $base,
                                   array $add = [],
                                   array $remove = []): array {
        return $this->hostCall("ai.register",
            ["name" => $name, "base" => $base,
             "add" => $add, "remove" => $remove]);
    }

    public function spawnEntity(string $type, float $x, float $y,
                                float $z, mixed $ai = null): void {
        $args = ["type" => $type,
                 "position" => ["x" => $x, "y" => $y, "z" => $z]];
        if ($ai !== null) {
            $args["ai"] = $ai;
        }
        $this->hostCall("entity.spawn", $args);
    }

    public function setAi(int $entityId, mixed $ai): void {
        $this->hostCall("entity.set_ai",
            ["id" => $entityId, "ai" => $ai]);
    }

    public function schedule(callable $fn, string $call, array $kw): ?int {
        $name = "task-" . (++$this->taskSeq);
        $this->tasks[$name] = $fn;
        $r = $this->hostCall($call, array_merge(["name" => $name], $kw));
        return isset($r["task_id"]) ? (int)$r["task_id"] : null;
    }

    private function send(array $msg): void {
        fwrite(STDOUT, json_encode($msg) . "\n");
        fflush(STDOUT);
    }

    private function readMessage(): ?array {
        $line = fgets(STDIN);
        if ($line === false) {
            return null;
        }
        $decoded = json_decode(trim($line), true);
        return is_array($decoded) ? $decoded : [];
    }

    /** @return array{0: array, 1: array} listeners, commands */
    private function scan(): array {
        $listeners = [];
        $commands = [];
        $ref = new \ReflectionClass($this);
        foreach ($ref->getMethods() as $method) {
            foreach ($method->getAttributes() as $attr) {
                $attributeName = $attr->getName();
                if ($attributeName === On::class
                    || $attributeName === "Velors\\On") {
                    $on = $attr->newInstance();
                    $listeners[] = [
                        "event" => $on->event, "phase" => $on->phase,
                        "priority" => $on->priority,
                        "ignore_cancelled" => $on->ignoreCancelled,
                        "_method" => $method->getName(),
                    ];
                } elseif ($attributeName === Command::class
                    || $attributeName === "Velors\\Command") {
                    $cmd = $attr->newInstance();
                    $commands[] = [
                        "name" => $cmd->name,
                        "description" => $cmd->description,
                        "usage" => $cmd->usage, "aliases" => $cmd->aliases,
                        "permission" => $cmd->permission,
                        "params" => $cmd->params,
                        "_method" => $method->getName(),
                    ];
                }
            }
        }
        return [$listeners, $commands];
    }

    public function run(): void {
        [$listeners, $commands] = $this->scan();
        $this->listeners = $listeners;
        $this->commands = $commands;
        while (true) {
            $msg = $this->pending !== []
                ? array_shift($this->pending)
                : $this->readMessage();
            if ($msg === null) {
                return;
            }
            $method = $msg["method"] ?? "";
            $params = $msg["params"] ?? [];
            $id = $msg["id"] ?? null;
            try {
                $result = $this->dispatch(
                    $method, $params, $listeners, $commands);
            } catch (\Throwable $e) {
                fwrite(STDERR, "handler error in $method: {$e->getMessage()}\n");
                if ($id !== null) {
                    $this->send(["jsonrpc" => "2.0", "id" => $id,
                        "error" => ["code" => -32000,
                                    "message" => $e->getMessage()]]);
                }
                continue;
            }
            if ($result === false && $method === "lifecycle.shutdown") {
                return;
            }
            if ($id !== null) {
                $this->send(["jsonrpc" => "2.0", "id" => $id,
                             "result" => $result]);
            }
        }
    }

    private function dispatch(string $method, array $params,
                              array $listeners, array $commands): mixed {
        switch ($method) {
            case "lifecycle.hello":
                $this->info = $params["plugin"] ?? [];
                $this->config = $this->info["config"] ?? [];
                $strip = fn($rows) => array_map(
                    fn($r) => array_merge(
                        array_diff_key($r, ["_method" => 1]),
                        ["handler" => $r["_method"]]), $rows);
                return ["listeners" => $strip($listeners),
                        "commands" => $strip($commands)];
            case "lifecycle.load":
                $this->onLoad();
                return new \stdClass();
            case "lifecycle.enable":
                $this->onEnable();
                return new \stdClass();
            case "lifecycle.disable":
                $this->onDisable();
                return new \stdClass();
            case "lifecycle.shutdown":
                return false;
            case "event.before":
            case "event.after":
                $phase = $method === "event.before" ? "before" : "after";
                if (($params["event"] ?? "") === "form.response"
                    && $phase === "after") {
                    $data = $params["data"] ?? [];
                    $fid = $data["form_id"] ?? null;
                    if ($fid !== null
                        && isset($this->formCallbacks[$fid])) {
                        $cb = $this->formCallbacks[$fid];
                        unset($this->formCallbacks[$fid]);
                        $cb(new Player($this, $data["player"] ?? []),
                            ($data["closed"] ?? false)
                                ? null : ($data["response"] ?? null));
                    }
                }
                $event = new Event($this, $params["event"] ?? "",
                                   $params["data"] ?? []);
                foreach ($listeners as $l) {
                    if ($l["event"] === ($params["event"] ?? "")
                        && $l["phase"] === $phase
                        && (($params["handler"] ?? "") === ""
                            || ($params["handler"] ?? "") === $l["_method"])) {
                        $this->{$l["_method"]}($event);
                    }
                }
                return $event->data;
            case "command.execute":
                foreach ($commands as $c) {
                    if ($c["name"] === ($params["command"] ?? "")) {
                        $sender = new Player(
                            $this, $params["sender"] ?? []);
                        $result = $this->{$c["_method"]}(
                            $sender, $params["args"] ?? []);
                        return ["message" => $result === null
                            ? "" : (string)$result];
                    }
                }
                return ["error" => "unknown command"];
            case "task.run":
                $fn = $this->tasks[$params["name"] ?? ""] ?? null;
                if ($fn !== null) {
                    $fn();
                }
                return new \stdClass();
            case "service.call":
                $fn = $this->services[$params["name"] ?? ""] ?? null;
                if ($fn === null) {
                    return ["error" => "no service"];
                }
                return $fn($params["method"] ?? "",
                           $params["payload"] ?? null);
            default:
                return new \stdClass();
        }
    }
}
