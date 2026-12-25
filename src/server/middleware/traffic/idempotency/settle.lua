-- Stores the response, or frees the key if none is given. Does nothing if the key now
-- belongs to another request or already has a response.
-- ARGV: token, then milliseconds to keep it, head and body.
if redis.call('HGET', KEYS[1], 'token') ~= ARGV[1] or redis.call('HEXISTS', KEYS[1], 'head') == 1 then
    return redis.status_reply('OK')
end
if ARGV[2] then
    redis.call('HSET', KEYS[1], 'head', ARGV[3], 'body', ARGV[4])
    redis.call('PEXPIRE', KEYS[1], ARGV[2])
else
    redis.call('DEL', KEYS[1])
end
return redis.status_reply('OK')
