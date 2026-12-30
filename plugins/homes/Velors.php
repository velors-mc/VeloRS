<?php
declare(strict_types=1);

/**
 * Backward-compatible bootstrap for the modular VeloRS PHP SDK.
 *
 * Prefer a Composer-installed SDK, then the self-contained local SDK copy,
 * and finally the SDK source tree itself. Existing plugins may continue
 * requiring Velors.php and using the legacy Velors\\PluginBase, Velors\\On,
 * Velors\\Player, and related class names.
 * @package velors Plugin SDK
 */

$velorsAutoloadCandidates = [
    __DIR__ . '/vendor/velors/php-sdk/autoload.php',
    __DIR__ . '/lib/velors/php-sdk/autoload.php',
    __DIR__ . '/autoload.php',
];

foreach ($velorsAutoloadCandidates as $velorsAutoloadFile) {
    if (is_file($velorsAutoloadFile)) {
        require_once $velorsAutoloadFile;
        return;
    }
}

throw new RuntimeException(
    'VeloRS PHP SDK autoloader was not found. Expected vendor/velors/php-sdk, '
    . 'lib/velors/php-sdk, or a sibling autoload.php.'
);
