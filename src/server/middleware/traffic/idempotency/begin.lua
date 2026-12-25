-- Takes the key if it is free, or says what it is used for.
-- ARGV: fingerprint, token, milliseconds to hold it.
-- Returns the state, and the stored head and body if there are any.
local entry = redis.call('HMGET', KEYS[1], 'fingerprint', 'head', 'body')
if not entry[1] then
    redis.call('HSET', KEYS[1], 'fingerprint', ARGV[1], 'token', ARGV[2])
    redis.call('PEXPIRE', KEYS[1], ARGV[3])
    return {'started', '', ''}
end
if entry[1] ~= ARGV[1] then
    return {'mismatch', '', ''}
end
if not entry[2] then
    return {'running', '', ''}
end
return {'done', entry[2], entry[3]}
