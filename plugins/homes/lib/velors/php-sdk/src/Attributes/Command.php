<?php
declare(strict_types=1);

namespace Velors\Attributes;

#[\Attribute(\Attribute::TARGET_METHOD)]
final class Command {
    public function __construct(
        public string $name,
        public string $description = "",
        public string $usage = "",
        public array $aliases = [],
        public ?string $permission = null,
        public array $params = [],
    ) {}
}
