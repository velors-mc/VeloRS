<?php
declare(strict_types=1);

/**
 * velors Plugin SDK autoloader.
 *
 * The SDK follows PSR-4 under the Velors namespace. Legacy root-level class
 * names remain available for plugins written against the single-file SDK.
 * @package velors Plugin SDK
 */

$velorsLegacyAliases = [
    'Velors\\On' => 'Velors\\Attributes\\On',
    'Velors\\Command' => 'Velors\\Attributes\\Command',
    'Velors\\PluginBase' => 'Velors\\Plugin\\PluginBase',
    'Velors\\Player' => 'Velors\\Player\\Player',
    'Velors\\World' => 'Velors\\World\\World',
    'Velors\\Inventory' => 'Velors\\Inventory\\Inventory',
    'Velors\\Event' => 'Velors\\Event\\Event',
    'Velors\\Logger' => 'Velors\\Logging\\Logger',
    'Velors\\Scheduler' => 'Velors\\Scheduling\\Scheduler',
];

spl_autoload_register(
    static function (string $class) use ($velorsLegacyAliases): void {
        if (isset($velorsLegacyAliases[$class])) {
            $target = $velorsLegacyAliases[$class];

            if (class_exists($target) && !class_exists($class, false)) {
                class_alias($target, $class);
            }

            return;
        }

        $prefix = 'Velors\\';
        if (!str_starts_with($class, $prefix)) {
            return;
        }

        $relativeClass = substr($class, strlen($prefix));
        $file = __DIR__ . '/src/'
            . str_replace('\\', DIRECTORY_SEPARATOR, $relativeClass)
            . '.php';

        if (is_file($file)) {
            require_once $file;
        }
    }
);
