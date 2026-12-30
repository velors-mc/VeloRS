<?php
declare(strict_types=1);

namespace Velors\Scheduling;

use Velors\Plugin\PluginBase;

final class Scheduler {
    public function __construct(private PluginBase $plugin) {}

    public function runLater(callable $fn, int $delayTicks = 1): ?int {
        return $this->plugin->schedule($fn, "scheduler.run_later",
            ["delay_ticks" => $delayTicks]);
    }

    public function runTimer(callable $fn, int $delayTicks = 1,
                             int $periodTicks = 20): ?int {
        return $this->plugin->schedule($fn, "scheduler.run_timer",
            ["delay_ticks" => $delayTicks, "period_ticks" => $periodTicks]);
    }

    public function runAsyncLater(callable $fn, int $delayMs = 1000): ?int {
        return $this->plugin->schedule($fn, "scheduler.run_async_later",
            ["delay_ms" => $delayMs]);
    }

    public function runAsyncTimer(callable $fn, int $delayMs = 1000,
                                  int $periodMs = 1000): ?int {
        return $this->plugin->schedule($fn, "scheduler.run_async_timer",
            ["delay_ms" => $delayMs, "period_ms" => $periodMs]);
    }

    public function cancel(int $taskId): void {
        $this->plugin->hostCall("scheduler.cancel", ["task_id" => $taskId]);
    }
}
