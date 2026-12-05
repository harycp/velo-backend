-- FIN-103: Idempotent seed data for Indonesian financial institutions (switching codes + VA routing)
-- and deterministic Indonesian merchant dictionary grounded in real SeaBank, BCA, Mandiri, and Jago statements.

INSERT INTO institutions (code, name, kind, switching_bank_code, va_routing_rules)
VALUES
    ('SEABANK',         'PT Bank Seabank Indonesia',   'DIGITAL_BANK', '535', '{"aliases": ["BKE", "MBKBKE DIGI", "SEABANK"]}'::jsonb),
    ('BCA',             'Bank Central Asia (BCA)',     'BANK',         '014', '{"aliases": ["BCA", "TAHAPAN"]}'::jsonb),
    ('MANDIRI',         'Bank Mandiri',                'BANK',         '008', '{"aliases": ["MANDIRI", "LIVIN", "LLG-MANDIRI"]}'::jsonb),
    ('JAGO',            'Bank Jago',                   'DIGITAL_BANK', '542', '{"aliases": ["JAGO", "BANK JAGO"]}'::jsonb),
    ('BRI',             'Bank Rakyat Indonesia (BRI)', 'BANK',         '002', '{"aliases": ["BRI", "BRIMO"]}'::jsonb),
    ('BNI',             'Bank Negara Indonesia (BNI)', 'BANK',         '009', '{"aliases": ["BNI", "WONDR"]}'::jsonb),
    ('BLU',             'blu by BCA Digital',          'DIGITAL_BANK', '501', '{"aliases": ["BLU", "BCA DIGITAL"]}'::jsonb),
    ('BSI',             'Bank Syariah Indonesia (BSI)','BANK',         '451', '{"aliases": ["BSI"]}'::jsonb),
    ('CIMB',            'CIMB Niaga',                  'BANK',         '022', '{"aliases": ["CIMB", "OCTO"]}'::jsonb),
    ('PERMATA',         'Bank Permata',                'BANK',         '013', '{"aliases": ["PERMATA"]}'::jsonb),
    ('SHOPEEPAY',       'ShopeePay',                   'EWALLET',      NULL,  '{"BCA_VA_PREFIX": ["12208"], "MANDIRI_VA_PREFIX": ["893"], "aliases": ["SHOPEEPAY", "AIRPAY"]}'::jsonb),
    ('GOPAY',           'GoPay',                       'EWALLET',      NULL,  '{"BCA_VA_PREFIX": ["70001"], "MANDIRI_VA_PREFIX": ["60737"], "aliases": ["GOPAY"]}'::jsonb),
    ('OVO',             'OVO',                         'EWALLET',      NULL,  '{"BCA_VA_PREFIX": ["39358"], "MANDIRI_VA_PREFIX": ["60001"], "aliases": ["OVO"]}'::jsonb),
    ('DANA',            'DANA',                        'EWALLET',      NULL,  '{"BCA_VA_PREFIX": ["3901"],  "MANDIRI_VA_PREFIX": ["89508"], "aliases": ["DANA"]}'::jsonb),
    ('CASH',            'Uang Tunai',                  'CASH',         NULL,  '{}'::jsonb),
    ('PEGADAIAN_TRING', 'Pegadaian Digital / Tring',   'INVESTMENT',   NULL,  '{"aliases": ["TRING", "TRINGS", "PEGADAIAN"]}'::jsonb),
    ('BIBIT',           'Bibit Reksa Dana',            'INVESTMENT',   NULL,  '{"aliases": ["BIBIT"]}'::jsonb),
    ('STOCKBIT',        'Stockbit Sekuritas',          'INVESTMENT',   NULL,  '{"aliases": ["STOCKBIT"]}'::jsonb)
ON CONFLICT (code) DO NOTHING;

INSERT INTO global_merchant_dictionary (
    id,
    priority,
    match_operator,
    pattern_upper,
    direction,
    canonical_merchant_name,
    suggested_tx_type,
    suggested_category_slug,
    is_micro_interest
)
VALUES
    -- Interest, Payroll, Refunds & Bank Admin Fees (Highest Priority)
    ('0193a000-0000-7000-8000-000000000001', 10, 'CONTAINS',    'SAVINGS INTEREST',       'INCOMING', 'Bunga Tabungan Harian',   'INCOME',  'dividen_bunga',      TRUE),
    ('0193a000-0000-7000-8000-000000000002', 15, 'CONTAINS',    'PAYROLL',                'INCOMING', 'Payroll Gaji',            'INCOME',  'gaji',               FALSE),
    ('0193a000-0000-7000-8000-000000000003', 20, 'STARTS_WITH', 'REFUND -',               'INCOMING', 'Refund Merchant',         'REFUND',  'belanja_gaya_hidup', FALSE),
    ('0193a000-0000-7000-8000-000000000004', 20, 'CONTAINS',    'RFNDVA',                 'INCOMING', 'Refund Virtual Account',  'REFUND',  'belanja_gaya_hidup', FALSE),
    ('0193a000-0000-7000-8000-000000000005', 25, 'CONTAINS',    'BIAYA ADM',              'OUTGOING', 'Biaya Admin Bank',        'EXPENSE', 'lain_lain',          FALSE),

    -- Transportasi, Commuter, BBM & Parkir
    ('0193a000-0000-7000-8000-000000000010', 40, 'CONTAINS',    'KCI C ACCESS',           'OUTGOING', 'Commuter Line (KRL)',     'EXPENSE', 'transportasi',       FALSE),
    ('0193a000-0000-7000-8000-000000000011', 40, 'CONTAINS',    'PAKUAN NUSANTARA',       'OUTGOING', 'Parkir Pakuan Nusantara', 'EXPENSE', 'transportasi',       FALSE),
    ('0193a000-0000-7000-8000-000000000012', 40, 'CONTAINS',    'IOTERA',                 'OUTGOING', 'Parkir Iotera',           'EXPENSE', 'transportasi',       FALSE),
    ('0193a000-0000-7000-8000-000000000013', 40, 'CONTAINS',    'PARKEE',                 'OUTGOING', 'Parkir Parkee',           'EXPENSE', 'transportasi',       FALSE),
    ('0193a000-0000-7000-8000-000000000014', 40, 'CONTAINS',    'SPBU',                   'OUTGOING', 'SPBU BBM',                'EXPENSE', 'transportasi',       FALSE),
    ('0193a000-0000-7000-8000-000000000015', 45, 'CONTAINS',    'TRANSJAKARTA',           'OUTGOING', 'TransJakarta',            'EXPENSE', 'transportasi',       FALSE),
    ('0193a000-0000-7000-8000-000000000016', 45, 'CONTAINS',    'MRT JAKARTA',            'OUTGOING', 'MRT Jakarta',             'EXPENSE', 'transportasi',       FALSE),
    ('0193a000-0000-7000-8000-000000000017', 50, 'CONTAINS',    'GOJEK',                  'OUTGOING', 'Gojek',                   'EXPENSE', 'transportasi',       FALSE),
    ('0193a000-0000-7000-8000-000000000018', 50, 'CONTAINS',    'GRAB',                   'OUTGOING', 'Grab',                    'EXPENSE', 'transportasi',       FALSE),

    -- Minimarket & Kebutuhan Harian
    ('0193a000-0000-7000-8000-000000000020', 50, 'CONTAINS',    'INDOMARET',              'OUTGOING', 'Indomaret',               'EXPENSE', 'makanan_minuman',    FALSE),
    ('0193a000-0000-7000-8000-000000000021', 50, 'CONTAINS',    'IDM ',                   'OUTGOING', 'Indomaret',               'EXPENSE', 'makanan_minuman',    FALSE),
    ('0193a000-0000-7000-8000-000000000022', 50, 'CONTAINS',    'ALFA_',                  'OUTGOING', 'Alfamart',                'EXPENSE', 'makanan_minuman',    FALSE),
    ('0193a000-0000-7000-8000-000000000023', 50, 'CONTAINS',    'ALFAMART',               'OUTGOING', 'Alfamart',                'EXPENSE', 'makanan_minuman',    FALSE),
    ('0193a000-0000-7000-8000-000000000024', 50, 'STARTS_WITH', 'FMI ',                   'OUTGOING', 'FamilyMart Indonesia',    'EXPENSE', 'makanan_minuman',    FALSE),
    ('0193a000-0000-7000-8000-000000000025', 50, 'CONTAINS',    'LWSN_',                  'OUTGOING', 'Lawson',                  'EXPENSE', 'makanan_minuman',    FALSE),
    ('0193a000-0000-7000-8000-000000000026', 50, 'CONTAINS',    'LAWSON',                 'OUTGOING', 'Lawson',                  'EXPENSE', 'makanan_minuman',    FALSE),

    -- Makan di Luar & Kafe
    ('0193a000-0000-7000-8000-000000000030', 60, 'CONTAINS',    'KOPI KENANGAN',          'OUTGOING', 'Kopi Kenangan',           'EXPENSE', 'makan_luar_kafe',    FALSE),
    ('0193a000-0000-7000-8000-000000000031', 60, 'CONTAINS',    'JAGOCOFFEE',             'OUTGOING', 'Jago Coffee',             'EXPENSE', 'makan_luar_kafe',    FALSE),
    ('0193a000-0000-7000-8000-000000000032', 60, 'CONTAINS',    'SOLARIA',                'OUTGOING', 'Solaria',                 'EXPENSE', 'makan_luar_kafe',    FALSE),
    ('0193a000-0000-7000-8000-000000000033', 60, 'CONTAINS',    'MCD ',                   'OUTGOING', 'McDonald''s',             'EXPENSE', 'makan_luar_kafe',    FALSE),
    ('0193a000-0000-7000-8000-000000000034', 60, 'CONTAINS',    'GOKANA',                 'OUTGOING', 'Gokana Ramen & Teppan',   'EXPENSE', 'makan_luar_kafe',    FALSE),
    ('0193a000-0000-7000-8000-000000000035', 60, 'CONTAINS',    'KIMUKATSU',              'OUTGOING', 'Kimukatsu',               'EXPENSE', 'makan_luar_kafe',    FALSE),
    ('0193a000-0000-7000-8000-000000000036', 60, 'CONTAINS',    'TOM SUSHI',              'OUTGOING', 'Tom Sushi',               'EXPENSE', 'makan_luar_kafe',    FALSE),

    -- Tagihan, Utilitas, Hiburan & Belanja
    ('0193a000-0000-7000-8000-000000000040', 60, 'CONTAINS',    'PT INDOSAT',             'OUTGOING', 'Indosat Ooredoo',         'EXPENSE', 'tagihan_utilitas',   FALSE),
    ('0193a000-0000-7000-8000-000000000041', 60, 'CONTAINS',    'TELEKOMUNIKASI SELULA',  'OUTGOING', 'Telkomsel',               'EXPENSE', 'tagihan_utilitas',   FALSE),
    ('0193a000-0000-7000-8000-000000000042', 60, 'EXACT',       'XL',                     'OUTGOING', 'XL Axiata',               'EXPENSE', 'tagihan_utilitas',   FALSE),
    ('0193a000-0000-7000-8000-000000000043', 65, 'CONTAINS',    'SPOTIFY',                'OUTGOING', 'Spotify',                 'EXPENSE', 'hiburan_langganan',  FALSE),
    ('0193a000-0000-7000-8000-000000000044', 65, 'CONTAINS',    'NETFLIX',                'OUTGOING', 'Netflix',                 'EXPENSE', 'hiburan_langganan',  FALSE),
    ('0193a000-0000-7000-8000-000000000045', 65, 'CONTAINS',    'XXI',                    'OUTGOING', 'Cinema XXI',              'EXPENSE', 'hiburan_langganan',  FALSE),
    ('0193a000-0000-7000-8000-000000000046', 70, 'CONTAINS',    'TRAVELOKA',              'OUTGOING', 'Traveloka',               'EXPENSE', 'liburan_perjalanan', FALSE),
    ('0193a000-0000-7000-8000-000000000047', 75, 'CONTAINS',    'TOKOPEDIA',              'OUTGOING', 'Tokopedia',               'EXPENSE', 'belanja_gaya_hidup', FALSE),
    ('0193a000-0000-7000-8000-000000000048', 80, 'EXACT',       'SHOPEE',                 'OUTGOING', 'Shopee',                  'EXPENSE', 'belanja_gaya_hidup', FALSE)
ON CONFLICT (match_operator, pattern_upper, direction) DO NOTHING;
